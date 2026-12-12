use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::future::Future;
use std::io::{self, Read, Seek, SeekFrom};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use bytes::{Bytes, BytesMut};
use pear_core::TrackId;
use reqwest::{Client, StatusCode, header};
use serde::{Deserialize, Serialize};
use symphonia::core::io::MediaSource;
use tokio::runtime::Handle;
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use tracing::{debug, trace, warn};

use crate::error::{AudioError, AudioResult};
use crate::stream::{
    StreamBufferHandle, StreamCancelToken, StreamConfig, StreamUrlResolver,
    effective_stream_user_agent, merge_byte_ranges,
};

const MAX_SABR_REQUESTS: usize = 64;
const MAX_SABR_BYTES: usize = 64 * 1024 * 1024;
const MAX_REDIRECTS: usize = 5;
const MAX_EMPTY_RESPONSES: usize = 2;
const MAX_SESSION_ROTATIONS: usize = 24;
const MAX_BACKOFF_ONLY_RESPONSES: usize = 6;
const MAX_NETWORK_RETRIES: u8 = 2;
const MAX_BACKOFF_MS: u64 = 15_000;

const UMP_PART_MEDIA_HEADER: u32 = 20;
const UMP_PART_MEDIA: u32 = 21;
const UMP_PART_MEDIA_END: u32 = 22;
const UMP_PART_NEXT_REQUEST_POLICY: u32 = 35;
const UMP_PART_FORMAT_INIT_METADATA: u32 = 42;
const UMP_PART_SABR_REDIRECT: u32 = 43;
const UMP_PART_SABR_ERROR: u32 = 44;
const UMP_PART_SABR_CONTEXT_UPDATE: u32 = 57;
const UMP_PART_STREAM_PROTECTION_STATUS: u32 = 58;
const UMP_PART_SABR_CONTEXT_SENDING_POLICY: u32 = 59;

const DEFAULT_BANDWIDTH_ESTIMATE: u64 = 20_000_000;
const ENABLED_TRACK_TYPES_AUDIO_ONLY: u64 = 1;

/// Parameters required to stream audio via YouTube's native SABR/UMP protocol.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SabrStreamParams {
    pub abr_url: String,
    pub ustreamer_config: String,
    pub po_token: Option<String>,
    pub itag: u32,
    pub last_modified: u64,
    pub xtags: Option<String>,
    pub client_name: i32,
    pub client_version: String,
}

#[derive(Debug, Clone)]
enum SabrFatalError {
    Network(String),
    Expired(u16),
}

impl SabrFatalError {
    fn to_audio_error(&self) -> AudioError {
        match self {
            Self::Network(msg) => AudioError::Network(msg.clone()),
            Self::Expired(status) => AudioError::StreamExpired { status: *status },
        }
    }
}

#[derive(Debug)]
struct SabrBufferState {
    chunks: BTreeMap<u64, Bytes>,
    cached_bytes: usize,
    declared_len: Option<u64>,
    received_end: u64,
    mime_type: Option<String>,
    download_complete: bool,
    fatal_error: Option<SabrFatalError>,
    last_expired_status: Option<u16>,
    seek_target: Option<u64>,
    seek_epoch: u64,
}

impl SabrBufferState {
    fn new(declared_len: Option<u64>, mime_type: Option<String>) -> Self {
        Self {
            chunks: BTreeMap::new(),
            cached_bytes: 0,
            declared_len: declared_len.filter(|&n| n > 0),
            received_end: 0,
            mime_type,
            download_complete: false,
            fatal_error: None,
            last_expired_status: None,
            seek_target: None,
            seek_epoch: 0,
        }
    }

    fn contains_offset(&self, offset: u64) -> bool {
        if let Some((&chunk_start, chunk_data)) = self.chunks.range(..=offset).next_back() {
            let chunk_end = chunk_start.saturating_add(chunk_data.len() as u64);
            return offset < chunk_end;
        }
        false
    }

    /// Inserts a byte slice at `start`, trimming or subsuming overlapping chunks
    /// so that `self.chunks` always holds strictly disjoint intervals.
    fn insert_chunk(&mut self, mut start: u64, mut data: Bytes) {
        if data.is_empty() {
            return;
        }

        if let Some((&pred_start, pred_data)) = self.chunks.range(..=start).next_back() {
            let pred_end = pred_start.saturating_add(pred_data.len() as u64);
            if pred_end > start {
                let trim = usize::try_from(pred_end - start).unwrap_or(usize::MAX);
                if trim >= data.len() {
                    return;
                }
                data = data.slice(trim..);
                start = pred_end;
            }
        }

        loop {
            let new_end = start.saturating_add(data.len() as u64);
            let next_succ = self
                .chunks
                .range(start..)
                .next()
                .map(|(&succ_start, succ_data)| {
                    (succ_start, succ_start.saturating_add(succ_data.len() as u64))
                });
            let Some((succ_start, succ_end)) = next_succ else {
                break;
            };
            if succ_start >= new_end {
                break;
            }
            if succ_end <= new_end {
                if let Some(removed) = self.chunks.remove(&succ_start) {
                    self.cached_bytes = self.cached_bytes.saturating_sub(removed.len());
                }
            } else {
                let keep = usize::try_from(succ_start - start).unwrap_or(usize::MAX);
                data = data.slice(..keep.min(data.len()));
                break;
            }
        }

        if !data.is_empty() {
            let len = data.len();
            let end = start.saturating_add(len as u64);
            self.chunks.insert(start, data);
            self.cached_bytes = self.cached_bytes.saturating_add(len);
            self.received_end = self.received_end.max(end);
            if self.seek_target.is_some_and(|target| self.contains_offset(target)) {
                self.seek_target = None;
            }
        }
    }
}

fn is_contiguous_from_zero(chunks: &BTreeMap<u64, Bytes>, target_len: u64) -> bool {
    if target_len == 0 {
        return true;
    }
    let mut covered: u64 = 0;
    for (&start, data) in chunks {
        if start > covered {
            return false;
        }
        let end = start.saturating_add(data.len() as u64);
        covered = covered.max(end);
        if covered >= target_len {
            return true;
        }
    }
    covered >= target_len
}

/// Shared state between the background SABR fetch task, `SabrAudioStream`,
/// and `StreamBufferHandle`.
#[derive(Debug)]
pub(crate) struct SabrSharedState {
    inner: Mutex<SabrBufferState>,
    ready_cv: Condvar,
    seek_notify: Notify,
}

impl SabrSharedState {
    fn new(declared_len: Option<u64>, mime_type: Option<String>) -> Self {
        Self {
            inner: Mutex::new(SabrBufferState::new(declared_len, mime_type)),
            ready_cv: Condvar::new(),
            seek_notify: Notify::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, SabrBufferState> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn total_len(&self) -> Option<u64> {
        let state = self.lock();
        if state.download_complete && state.received_end > 0 {
            Some(state.received_end)
        } else {
            state.declared_len
        }
    }

    pub(crate) fn cached_bytes(&self) -> usize {
        self.lock().cached_bytes
    }

    pub(crate) fn mime_type(&self) -> Option<String> {
        self.lock().mime_type.clone()
    }

    pub(crate) fn buffered_byte_ranges(&self) -> Vec<(u64, u64)> {
        let state = self.lock();
        let raw: Vec<(u64, u64)> = state
            .chunks
            .iter()
            .map(|(&start, data)| (start, start.saturating_add(data.len() as u64)))
            .collect();
        merge_byte_ranges(&raw)
    }

    pub(crate) fn last_expired_status(&self) -> Option<u16> {
        self.lock().last_expired_status
    }
}

/// Native SABR/UMP streaming [`MediaSource`] backed by a background Tokio fetch task.
///
/// `Read` blocks only on the dedicated audio decoding OS thread while waiting for
/// segments from the background Tokio task; no network I/O blocks Tokio workers or UI.
pub struct SabrAudioStream {
    shared: Arc<SabrSharedState>,
    cancel: StreamCancelToken,
    fetch_task: JoinHandle<()>,
    pos: u64,
}

impl SabrAudioStream {
    /// Opens a native SABR/UMP audio stream and starts fetching segments in the background.
    #[allow(clippy::too_many_arguments)]
    pub fn open_with_cancel(
        track_id: TrackId,
        params: SabrStreamParams,
        content_length: Option<u64>,
        mime_type: Option<String>,
        http_client: Client,
        runtime: Handle,
        config: StreamConfig,
        url_resolver: Option<Arc<dyn StreamUrlResolver>>,
        cancel: StreamCancelToken,
    ) -> AudioResult<Self> {
        if cancel.is_cancelled() {
            return Err(AudioError::Cancelled);
        }
        if params.abr_url.trim().is_empty() {
            return Err(AudioError::Network(
                "SABR stream missing abr_url".to_owned(),
            ));
        }

        let ustreamer_config_bytes = decode_base64_flexible(&params.ustreamer_config)?;
        let po_token_bytes = match params.po_token.as_deref() {
            Some(tok) if !tok.trim().is_empty() => Some(decode_base64_flexible(tok)?),
            _ => None,
        };

        let shared = Arc::new(SabrSharedState::new(content_length, mime_type));
        let task_shared = Arc::clone(&shared);
        let task_cancel = cancel.clone();

        let fetch_task = runtime.spawn(async move {
            run_sabr_fetch_loop(
                track_id,
                params,
                ustreamer_config_bytes,
                po_token_bytes,
                http_client,
                config,
                url_resolver,
                task_cancel,
                task_shared,
            )
            .await;
        });

        Ok(Self {
            shared,
            cancel,
            fetch_task,
            pos: 0,
        })
    }

    /// Returns a thread-safe buffering state observer.
    #[must_use]
    pub fn buffer_handle(&self) -> StreamBufferHandle {
        StreamBufferHandle::from_sabr(Arc::clone(&self.shared))
    }
}

impl Drop for SabrAudioStream {
    fn drop(&mut self) {
        self.fetch_task.abort();
    }
}

impl Read for SabrAudioStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            if self.cancel.is_cancelled() {
                return Err(io::Error::other(AudioError::Cancelled));
            }
            let state = self.shared.lock();
            if let Some((&chunk_start, chunk_data)) = state.chunks.range(..=self.pos).next_back() {
                let chunk_end = chunk_start.saturating_add(chunk_data.len() as u64);
                if self.pos < chunk_end {
                    let rel = (self.pos - chunk_start) as usize;
                    let available = &chunk_data[rel..];
                    let to_copy = available.len().min(buf.len());
                    buf[..to_copy].copy_from_slice(&available[..to_copy]);
                    self.pos = self.pos.saturating_add(to_copy as u64);
                    return Ok(to_copy);
                }
            }
            if let Some(ref fatal) = state.fatal_error {
                return Err(io::Error::other(fatal.to_audio_error()));
            }
            if state.download_complete {
                if self.pos >= state.received_end {
                    debug!(
                        pos = self.pos,
                        received_end = state.received_end,
                        "SABR stream read reached EOF"
                    );
                    return Ok(0);
                }
                return Err(io::Error::other(AudioError::Network(format!(
                    "SABR stream missing byte range at offset {}",
                    self.pos
                ))));
            }
            let (_guard, _) = self
                .shared
                .ready_cv
                .wait_timeout(state, Duration::from_millis(50))
                .unwrap_or_else(PoisonError::into_inner);
            if self.cancel.is_cancelled() {
                return Err(io::Error::other(AudioError::Cancelled));
            }
        }
    }
}

impl Seek for SabrAudioStream {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        if self.cancel.is_cancelled() {
            return Err(io::Error::other(AudioError::Cancelled));
        }
        let next = match pos {
            SeekFrom::Start(offset) => offset,
            SeekFrom::Current(delta) => self.pos.checked_add_signed(delta).ok_or_else(|| {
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
        self.pos = next;
        let should_notify = {
            let mut state = self.shared.lock();
            if state.contains_offset(next) {
                state.seek_target = None;
                false
            } else if !state.download_complete
                && state.declared_len.is_none_or(|total| next < total)
            {
                state.seek_target = Some(next);
                state.seek_epoch = state.seek_epoch.wrapping_add(1);
                true
            } else {
                state.seek_target = None;
                false
            }
        };
        if should_notify {
            self.shared.seek_notify.notify_one();
        }
        Ok(next)
    }
}

impl MediaSource for SabrAudioStream {
    fn is_seekable(&self) -> bool {
        self.shared.total_len().is_some()
    }

    fn byte_len(&self) -> Option<u64> {
        self.shared.total_len()
    }
}

async fn run_cancellable<T, F>(cancel: &StreamCancelToken, fut: F) -> Option<T>
where
    F: Future<Output = T>,
{
    let notified = cancel.notified();
    tokio::pin!(notified);
    notified.as_mut().enable();
    if cancel.is_cancelled() {
        return None;
    }
    tokio::select! {
        biased;
        () = notified => None,
        res = fut => Some(res),
    }
}

fn append_request_number(base_url: &str, request_num: usize) -> String {
    if base_url.contains('?') {
        format!("{base_url}&rn={request_num}")
    } else {
        format!("{base_url}?rn={request_num}")
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct SegmentTiming {
    start_ms: u64,
    duration_ms: u64,
    time_range: Option<TimeRange>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct TimeRange {
    start_ticks: u64,
    duration_ticks: u64,
    timescale: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct BufferedRangeProto {
    start_time_ms: u64,
    duration_ms: u64,
    start_segment_index: u64,
    end_segment_index: u64,
    time_range: Option<TimeRange>,
}

impl BufferedRangeProto {
    fn end_time_ms(&self) -> u64 {
        self.start_time_ms.saturating_add(self.duration_ms)
    }
}

fn build_ebml_void_padding(gap_len: u64) -> Option<Bytes> {
    let total = usize::try_from(gap_len).ok()?;
    let mut buf = vec![0u8; total];
    match gap_len {
        2..=128 => {
            let payload_len = (gap_len - 2) as u8;
            buf[0] = 0xEC;
            buf[1] = 0x80 | payload_len;
        }
        129..=16_385 => {
            let payload_len = gap_len - 3;
            buf[0] = 0xEC;
            buf[1] = 0x40 | ((payload_len >> 8) as u8);
            buf[2] = (payload_len & 0xFF) as u8;
        }
        16_386..=2_097_154 => {
            let payload_len = gap_len - 4;
            buf[0] = 0xEC;
            buf[1] = 0x20 | ((payload_len >> 16) as u8);
            buf[2] = ((payload_len >> 8) & 0xFF) as u8;
            buf[3] = (payload_len & 0xFF) as u8;
        }
        _ => return None,
    }
    Some(Bytes::from(buf))
}

fn build_mp4_free_box_padding(gap_len: u64) -> Option<Bytes> {
    if gap_len < 8 || gap_len > u64::from(u32::MAX) {
        return None;
    }
    let total = usize::try_from(gap_len).ok()?;
    let mut buf = vec![0u8; total];
    buf[0..4].copy_from_slice(&(gap_len as u32).to_be_bytes());
    buf[4..8].copy_from_slice(b"free");
    Some(Bytes::from(buf))
}

fn build_container_gap_padding(mime_type: Option<&str>, gap_len: u64) -> Option<Bytes> {
    let mime = mime_type?.to_ascii_lowercase();
    if mime.contains("webm") {
        build_ebml_void_padding(gap_len)
    } else if mime.contains("mp4") || mime.contains("m4a") {
        build_mp4_free_box_padding(gap_len)
    } else {
        None
    }
}

fn compute_contiguous_buffered_range(
    segments: &BTreeMap<u64, SegmentTiming>,
) -> Option<BufferedRangeProto> {
    let first = segments.get(&1)?;
    let mut end_seg: u64 = 1;
    let mut total_duration_ms: u64 = first.duration_ms;

    let mut tr_start: Option<u64> = None;
    let mut tr_timescale: Option<u32> = None;
    let mut tr_duration_ticks: u64 = 0;
    let mut tr_valid = false;

    if let Some(tr) = first.time_range
        && tr.timescale > 0
    {
        tr_start = Some(tr.start_ticks);
        tr_timescale = Some(tr.timescale);
        tr_duration_ticks = tr.duration_ticks;
        tr_valid = true;
    }

    loop {
        let next_seq = end_seg.saturating_add(1);
        let Some(seg) = segments.get(&next_seq) else {
            break;
        };
        end_seg = next_seq;
        total_duration_ms = total_duration_ms.saturating_add(seg.duration_ms);
        if tr_valid {
            if let (Some(ts), Some(seg_tr)) = (tr_timescale, seg.time_range)
                && seg_tr.timescale == ts
            {
                tr_duration_ticks = tr_duration_ticks.saturating_add(seg_tr.duration_ticks);
            } else {
                tr_valid = false;
            }
        }
    }

    let time_range = if tr_valid {
        match (tr_start, tr_timescale) {
            (Some(start_ticks), Some(timescale)) if timescale > 0 => Some(TimeRange {
                start_ticks,
                duration_ticks: tr_duration_ticks,
                timescale,
            }),
            _ => None,
        }
    } else {
        None
    };

    Some(BufferedRangeProto {
        start_time_ms: first.start_ms,
        duration_ms: total_duration_ms,
        start_segment_index: 1,
        end_segment_index: end_seg,
        time_range,
    })
}

fn is_stream_incomplete(
    end_segment_number: Option<u64>,
    end_time_ms: Option<u64>,
    content_length: Option<u64>,
    last_segment_index: u64,
    buffered_end_ms: u64,
    received_end: u64,
) -> bool {
    if let Some(end_seg) = end_segment_number
        && end_seg > 0
        && last_segment_index < end_seg
    {
        return true;
    }
    if let Some(end_ms) = end_time_ms
        && end_ms > 0
        && buffered_end_ms.saturating_add(1_000) < end_ms
    {
        return true;
    }
    if end_segment_number.is_none()
        && end_time_ms.is_none()
        && let Some(total_len) = content_length
        && total_len > 0
        && received_end < total_len
    {
        return true;
    }
    false
}

#[allow(clippy::too_many_arguments)]
async fn run_sabr_fetch_loop(
    track_id: TrackId,
    mut params: SabrStreamParams,
    mut ustreamer_config: Vec<u8>,
    mut po_token: Option<Vec<u8>>,
    http_client: Client,
    config: StreamConfig,
    url_resolver: Option<Arc<dyn StreamUrlResolver>>,
    cancel: StreamCancelToken,
    shared: Arc<SabrSharedState>,
) {
    let mut current_url = params.abr_url.clone();
    let mut playback_cookie: Vec<u8> = Vec::new();
    let mut sabr_contexts: BTreeMap<i32, Vec<u8>> = BTreeMap::new();
    let mut active_sabr_context_types: BTreeSet<i32> = BTreeSet::new();
    let mut buffered_segments: BTreeMap<u64, SegmentTiming> = BTreeMap::new();
    let mut init_received = false;
    let mut init_end_offset: Option<u64> = None;
    let mut gap_bridged = false;
    let mut end_segment_number: Option<u64> = None;
    let mut end_time_ms: Option<u64> = None;
    let mut redirects_used: usize = 0;
    let mut empty_responses: usize = 0;
    let mut backoff_only_responses: usize = 0;
    let mut network_retries: u8 = 0;
    let mut session_media_bytes: u64 = 0;
    let mut session_rotations: usize = 0;
    let max_total_requests = MAX_SABR_REQUESTS.saturating_mul(MAX_SESSION_ROTATIONS + 1);
    let mut session_request_num: usize = 0;
    let mut total_requests: usize = 0;

    while session_request_num < MAX_SABR_REQUESTS && total_requests < max_total_requests {
        if cancel.is_cancelled() {
            break;
        }
        let request_num = session_request_num;
        session_request_num = session_request_num.saturating_add(1);
        total_requests = total_requests.saturating_add(1);

        let buffered_range = compute_contiguous_buffered_range(&buffered_segments);
        let mut player_time_ms = buffered_range
            .as_ref()
            .map_or(0, BufferedRangeProto::end_time_ms);
        let mut effective_buffered_range = buffered_range.as_ref();
        let seen_seek_epoch = {
            let mut state = shared.lock();
            if let Some(target) = state.seek_target {
                if state.contains_offset(target) {
                    state.seek_target = None;
                } else if let (Some(total), Some(total_ms)) = (state.declared_len, end_time_ms)
                    && total > 0
                    && total_ms > 0
                {
                    let clamped_target = target.min(total);
                    let estimated_ms = ((u128::from(clamped_target)
                        .saturating_mul(u128::from(total_ms)))
                        / u128::from(total))
                        .min(u128::from(total_ms)) as u64;
                    if target >= state.received_end && estimated_ms > player_time_ms {
                        player_time_ms = estimated_ms;
                        // Omit contiguous-from-1 buffered_range when jumping ahead so SABR serves the sought region.
                        effective_buffered_range = None;
                    }
                }
            }
            state.seek_epoch
        };
        let request_body = encode_abr_request(
            &params,
            &ustreamer_config,
            po_token.as_deref(),
            &playback_cookie,
            &sabr_contexts,
            &active_sabr_context_types,
            effective_buffered_range,
            init_received,
            player_time_ms,
        );
        let request_url = append_request_number(&current_url, request_num);
        let user_agent = effective_stream_user_agent(&current_url, &config.user_agent);

        if request_num == 0 {
            debug!(
                track_id = %track_id,
                itag = params.itag,
                last_modified = params.last_modified,
                xtags = ?params.xtags,
                client_name = params.client_name,
                client_version = %params.client_version,
                ustreamer_config_len = ustreamer_config.len(),
                po_token_len = po_token.as_ref().map_or(0, Vec::len),
                request_body_len = request_body.len(),
                "sending initial SABR UMP request"
            );
        }

        trace!(
            track_id = %track_id,
            request_num,
            itag = params.itag,
            player_time_ms,
            buffered_end_seg = ?buffered_range.as_ref().map(|r| r.end_segment_index),
            "sending SABR UMP POST request"
        );

        let send_fut = http_client
            .post(&request_url)
            .header(header::USER_AGENT, user_agent)
            .header(header::CONTENT_TYPE, "application/x-protobuf")
            .timeout(config.request_timeout)
            .body(request_body)
            .send();

        let Some(send_res) = run_cancellable(&cancel, send_fut).await else {
            break;
        };

        let response = match send_res {
            Ok(resp) => {
                network_retries = 0;
                resp
            }
            Err(err) => {
                if network_retries < MAX_NETWORK_RETRIES {
                    network_retries = network_retries.saturating_add(1);
                    let backoff_ms = 150u64.saturating_mul(1u64 << (network_retries - 1));
                    warn!(
                        track_id = %track_id,
                        attempt = network_retries,
                        backoff_ms,
                        %err,
                        "transient SABR POST error, retrying"
                    );
                    if run_cancellable(&cancel, tokio::time::sleep(Duration::from_millis(backoff_ms)))
                        .await
                        .is_none()
                    {
                        break;
                    }
                    continue;
                }
                let mut state = shared.lock();
                state.fatal_error = Some(SabrFatalError::Network(err.to_string()));
                break;
            }
        };

        let status = response.status();
        if matches!(status, StatusCode::FORBIDDEN | StatusCode::GONE) {
            let code = status.as_u16();
            let mut state = shared.lock();
            state.last_expired_status = Some(code);
            state.fatal_error = Some(SabrFatalError::Expired(code));
            break;
        }
        if !status.is_success() {
            let mut state = shared.lock();
            state.fatal_error = Some(SabrFatalError::Network(format!(
                "unexpected HTTP status {status} for SABR stream"
            )));
            break;
        }

        let body_fut = tokio::time::timeout(config.request_timeout, response.bytes());
        let Some(body_timeout_res) = run_cancellable(&cancel, body_fut).await else {
            break;
        };

        let body_bytes = match body_timeout_res {
            Ok(Ok(bytes)) => bytes,
            Ok(Err(err)) => {
                if network_retries < MAX_NETWORK_RETRIES {
                    network_retries = network_retries.saturating_add(1);
                    let backoff_ms = 150u64.saturating_mul(1u64 << (network_retries - 1));
                    warn!(
                        track_id = %track_id,
                        attempt = network_retries,
                        backoff_ms,
                        %err,
                        "transient SABR response read error, retrying"
                    );
                    if run_cancellable(&cancel, tokio::time::sleep(Duration::from_millis(backoff_ms)))
                        .await
                        .is_none()
                    {
                        break;
                    }
                    continue;
                }
                let mut state = shared.lock();
                state.fatal_error = Some(SabrFatalError::Network(err.to_string()));
                break;
            }
            Err(_) => {
                if network_retries < MAX_NETWORK_RETRIES {
                    network_retries = network_retries.saturating_add(1);
                    let backoff_ms = 150u64.saturating_mul(1u64 << (network_retries - 1));
                    warn!(
                        track_id = %track_id,
                        attempt = network_retries,
                        backoff_ms,
                        "SABR response body timed out, retrying"
                    );
                    if run_cancellable(&cancel, tokio::time::sleep(Duration::from_millis(backoff_ms)))
                        .await
                        .is_none()
                    {
                        break;
                    }
                    continue;
                }
                let mut state = shared.lock();
                state.fatal_error = Some(SabrFatalError::Network(
                    "SABR response body read timed out".to_owned(),
                ));
                break;
            }
        };

        let parsed = parse_ump_response(&body_bytes);
        let ump_part_ids = parsed.ump_part_ids;
        let control_part_hex = parsed.control_part_hex;

        if let Some(protection_status) = parsed.stream_protection_status
            && protection_status == 3
        {
            warn!(
                track_id = %track_id,
                protection_status,
                "SABR stream protection status rejected request"
            );
            let mut state = shared.lock();
            state.last_expired_status = Some(403);
            state.fatal_error = Some(SabrFatalError::Expired(403));
            debug!(
                track_id = %track_id,
                request_num,
                body_len = body_bytes.len(),
                ?ump_part_ids,
                ?control_part_hex,
                media_bytes = 0usize,
                "processed SABR UMP response"
            );
            break;
        }

        if let Some(sabr_err) = parsed.sabr_error {
            let mut state = shared.lock();
            state.fatal_error = Some(SabrFatalError::Network(format!(
                "SABR server error (type={}, code={})",
                sabr_err.error_type, sabr_err.code
            )));
            debug!(
                track_id = %track_id,
                request_num,
                body_len = body_bytes.len(),
                ?ump_part_ids,
                ?control_part_hex,
                media_bytes = 0usize,
                "processed SABR UMP response"
            );
            break;
        }

        let mut next_backoff_ms: u64 = 0;
        if let Some(policy) = parsed.next_request_policy {
            if let Some(cookie) = policy.playback_cookie
                && !cookie.is_empty()
            {
                playback_cookie = cookie;
            }
            next_backoff_ms = policy.backoff_time_ms;
        }

        for meta in parsed.format_init_metadata {
            if meta.itag == 0 || meta.itag == params.itag {
                if let Some(end_seg) = meta.end_segment_number
                    && end_seg > 0
                {
                    end_segment_number = Some(end_seg);
                }
                if let Some(et) = meta.end_time_ms
                    && et > 0
                {
                    end_time_ms = Some(et);
                }
            }
        }

        let mut updated_sabr_contexts = false;
        for update in parsed.sabr_context_updates {
            debug!(
                track_id = %track_id,
                context_type = update.context_type,
                scope = update.scope,
                value_len = update.value.len(),
                send_by_default = update.send_by_default,
                write_policy = update.write_policy,
                "received SABR_CONTEXT_UPDATE"
            );
            if !update.value.is_empty()
                && (update.write_policy != 2 || !sabr_contexts.contains_key(&update.context_type))
            {
                sabr_contexts.insert(update.context_type, update.value);
                updated_sabr_contexts = true;
            }
            if update.send_by_default && active_sabr_context_types.insert(update.context_type) {
                updated_sabr_contexts = true;
            }
        }
        for policy in parsed.sabr_context_sending_policies {
            for t in policy.start_policy {
                if active_sabr_context_types.insert(t) {
                    updated_sabr_contexts = true;
                }
            }
            for t in policy.stop_policy {
                if active_sabr_context_types.remove(&t) {
                    updated_sabr_contexts = true;
                }
            }
            for t in policy.discard_policy {
                if active_sabr_context_types.remove(&t) {
                    updated_sabr_contexts = true;
                }
                if sabr_contexts.remove(&t).is_some() {
                    updated_sabr_contexts = true;
                }
            }
        }

        let mut response_media_bytes: usize = 0;
        let mut hit_fatal_or_cap = false;

        for seg in parsed.segments {
            if seg.header.itag != 0 && seg.header.itag != params.itag {
                continue;
            }
            if seg.header.compression_algorithm != 0 {
                let mut state = shared.lock();
                state.fatal_error = Some(SabrFatalError::Network(format!(
                    "unsupported SABR media compression algorithm {}",
                    seg.header.compression_algorithm
                )));
                hit_fatal_or_cap = true;
                break;
            }
            if seg.data.is_empty() {
                continue;
            }

            let seg_len = seg.data.len();
            let head_hex = if tracing::enabled!(tracing::Level::DEBUG)
                && (seg.header.is_init_seg || seg.header.sequence_number <= 1)
            {
                Some(format_hex_preview(&seg.data, 16))
            } else {
                None
            };
            let offset: u64;
            {
                let mut state = shared.lock();
                if state.cached_bytes.saturating_add(seg_len) > MAX_SABR_BYTES {
                    warn!(
                        track_id = %track_id,
                        cached_bytes = state.cached_bytes,
                        "SABR stream reached maximum in-memory byte cap"
                    );
                    hit_fatal_or_cap = true;
                    break;
                }
                if let Some(cl) = seg.header.content_length
                    && cl > 0
                    && state.declared_len.is_none()
                {
                    state.declared_len = Some(cl);
                }
                offset = match seg.header.start_range {
                    Some(r) if seg.header.is_init_seg || r > 0 || seg.header.sequence_number == 0 => r,
                    _ => state.received_end,
                };

                if !seg.header.is_init_seg
                    && !gap_bridged
                    && let Some(init_end) = init_end_offset
                {
                    gap_bridged = true;
                    if let Some(first_media_start) = seg.header.start_range
                        && first_media_start > init_end
                    {
                        let gap_len = first_media_start - init_end;
                        let projected_bytes = (state.cached_bytes.saturating_add(seg_len) as u64)
                            .saturating_add(gap_len);
                        if projected_bytes <= MAX_SABR_BYTES as u64
                            && let Some(padding) =
                                build_container_gap_padding(state.mime_type.as_deref(), gap_len)
                        {
                            state.insert_chunk(init_end, padding);
                            debug!(
                                track_id = %track_id,
                                init_end,
                                first_media_start,
                                gap_len,
                                "bridged missing index_range gap between init and first media segment"
                            );
                        }
                    }
                }

                state.insert_chunk(offset, seg.data);
                response_media_bytes = response_media_bytes.saturating_add(seg_len);
            }
            shared.ready_cv.notify_all();

            debug!(
                track_id = %track_id,
                header_id = seg.header.header_id,
                is_init_seg = seg.header.is_init_seg,
                sequence_number = seg.header.sequence_number,
                start_range = ?seg.header.start_range,
                start_ms = seg.header.start_ms,
                duration_ms = seg.header.duration_ms,
                bytes_written = seg_len,
                head_hex = ?head_hex,
                "committed SABR media segment"
            );

            if seg.header.is_init_seg {
                init_received = true;
                init_end_offset = Some(offset.saturating_add(seg_len as u64));
            } else if seg.header.sequence_number > 0 {
                buffered_segments
                    .entry(seg.header.sequence_number)
                    .or_insert(SegmentTiming {
                        start_ms: seg.header.start_ms,
                        duration_ms: seg.header.duration_ms,
                        time_range: seg.header.time_range,
                    });
            }
        }

        debug!(
            track_id = %track_id,
            request_num,
            body_len = body_bytes.len(),
            ?ump_part_ids,
            ?control_part_hex,
            media_bytes = response_media_bytes,
            "processed SABR UMP response"
        );

        if hit_fatal_or_cap {
            break;
        }

        let done_by_length = {
            let state = shared.lock();
            match state.declared_len {
                Some(total) if total > 0 => is_contiguous_from_zero(&state.chunks, total),
                _ => false,
            }
        };
        let updated_buffered_range = compute_contiguous_buffered_range(&buffered_segments);
        let done_by_segments = match (end_segment_number, updated_buffered_range.as_ref()) {
            (Some(end_seg), Some(range)) if end_seg > 0 => range.end_segment_index >= end_seg,
            _ => false,
        };
        let done_by_time = match (
            end_segment_number,
            end_time_ms,
            updated_buffered_range.as_ref(),
        ) {
            (None, Some(end_ms), Some(range)) if end_ms > 0 => range.end_time_ms() >= end_ms,
            _ => false,
        };

        if done_by_length || done_by_segments || done_by_time {
            let mut state = shared.lock();
            state.download_complete = true;
            debug!(
                track_id = %track_id,
                received_end = state.received_end,
                cached_bytes = state.cached_bytes,
                "SABR stream download complete"
            );
            break;
        }

        let mut redirected = false;
        if let Some(redirect) = parsed.sabr_redirect {
            let trimmed = redirect.url.trim();
            if !(trimmed.starts_with("https://") || trimmed.starts_with("http://")) {
                let mut state = shared.lock();
                state.fatal_error = Some(SabrFatalError::Network(
                    "SABR redirect URL has invalid scheme".to_owned(),
                ));
                break;
            }
            redirects_used = redirects_used.saturating_add(1);
            if redirects_used > MAX_REDIRECTS {
                let mut state = shared.lock();
                state.fatal_error = Some(SabrFatalError::Network(
                    "SABR stream exceeded maximum redirects".to_owned(),
                ));
                break;
            }
            debug!(
                track_id = %track_id,
                redirects_used,
                "following SABR redirect URL on next request"
            );
            current_url = trimmed.to_owned();
            redirected = true;
        }

        if response_media_bytes > 0 {
            session_media_bytes = session_media_bytes.saturating_add(response_media_bytes as u64);
            empty_responses = 0;
            backoff_only_responses = 0;
        } else if redirected {
            empty_responses = 0;
        } else if next_backoff_ms > 0 {
            empty_responses = 0;
            backoff_only_responses = backoff_only_responses.saturating_add(1);
            if backoff_only_responses > MAX_BACKOFF_ONLY_RESPONSES {
                debug!(
                    track_id = %track_id,
                    backoff_only_responses,
                    "stopping SABR fetch loop after consecutive backoff-only responses"
                );
                break;
            }
        } else if !updated_sabr_contexts {
            empty_responses = empty_responses.saturating_add(1);
            if empty_responses >= MAX_EMPTY_RESPONSES {
                let (declared_len, received_end) = {
                    let state = shared.lock();
                    (state.declared_len, state.received_end)
                };
                let last_segment_index = updated_buffered_range
                    .as_ref()
                    .map_or(0, |r| r.end_segment_index);
                let buffered_end_ms = updated_buffered_range
                    .as_ref()
                    .map_or(0, BufferedRangeProto::end_time_ms);

                if is_stream_incomplete(
                    end_segment_number,
                    end_time_ms,
                    declared_len,
                    last_segment_index,
                    buffered_end_ms,
                    received_end,
                ) && session_media_bytes > 0
                    && session_rotations < MAX_SESSION_ROTATIONS
                    && let Some(resolver) = url_resolver.as_ref()
                {
                    let Some(resolve_res) =
                        run_cancellable(&cancel, resolver.resolve_stream_url(&track_id)).await
                    else {
                        break;
                    };
                    let resolved = match resolve_res {
                        Ok(resolved) => resolved,
                        Err(err) => {
                            warn!(
                                track_id = %track_id,
                                session_rotations,
                                %err,
                                "SABR session rotation failed to resolve fresh stream URL"
                            );
                            break;
                        }
                    };
                    let Some(fresh_sabr) = resolved.sabr else {
                        warn!(
                            track_id = %track_id,
                            session_rotations,
                            "SABR session rotation received non-SABR stream URL, stopping cleanly"
                        );
                        break;
                    };
                    if fresh_sabr.itag != params.itag
                        || fresh_sabr.last_modified != params.last_modified
                    {
                        warn!(
                            track_id = %track_id,
                            expected_itag = params.itag,
                            got_itag = fresh_sabr.itag,
                            expected_last_modified = params.last_modified,
                            got_last_modified = fresh_sabr.last_modified,
                            "SABR session rotation format mismatch, stopping cleanly"
                        );
                        break;
                    }
                    if fresh_sabr.abr_url.trim().is_empty() {
                        warn!(
                            track_id = %track_id,
                            session_rotations,
                            "SABR session rotation returned empty abr_url, stopping cleanly"
                        );
                        break;
                    }
                    let fresh_ustreamer_config =
                        match decode_base64_flexible(&fresh_sabr.ustreamer_config) {
                            Ok(bytes) => bytes,
                            Err(err) => {
                                warn!(
                                    track_id = %track_id,
                                    session_rotations,
                                    %err,
                                    "SABR session rotation returned invalid ustreamer_config, stopping cleanly"
                                );
                                break;
                            }
                        };
                    let fresh_po_token = match fresh_sabr.po_token.as_deref() {
                        Some(tok) if !tok.trim().is_empty() => match decode_base64_flexible(tok) {
                            Ok(bytes) => Some(bytes),
                            Err(err) => {
                                warn!(
                                    track_id = %track_id,
                                    session_rotations,
                                    %err,
                                    "SABR session rotation returned invalid po_token, stopping cleanly"
                                );
                                break;
                            }
                        },
                        _ => None,
                    };

                    current_url = fresh_sabr.abr_url.clone();
                    ustreamer_config = fresh_ustreamer_config;
                    po_token = fresh_po_token;
                    params.abr_url = fresh_sabr.abr_url;
                    params.ustreamer_config = fresh_sabr.ustreamer_config;
                    params.po_token = fresh_sabr.po_token;
                    params.client_name = fresh_sabr.client_name;
                    params.client_version = fresh_sabr.client_version;

                    playback_cookie.clear();
                    sabr_contexts.clear();
                    active_sabr_context_types.clear();
                    redirects_used = 0;
                    empty_responses = 0;
                    backoff_only_responses = 0;
                    session_media_bytes = 0;
                    session_request_num = 0;
                    session_rotations = session_rotations.saturating_add(1);

                    debug!(
                        track_id = %track_id,
                        session_rotations,
                        buffered_end_ms,
                        last_segment_index,
                        received_end,
                        "rotated SABR session to continue incomplete stream"
                    );
                    continue;
                }

                debug!(
                    track_id = %track_id,
                    empty_responses,
                    session_rotations,
                    session_media_bytes,
                    "stopping SABR fetch loop after consecutive empty responses"
                );
                break;
            }
        }

        if next_backoff_ms > 0 {
            let sleep_ms = next_backoff_ms.min(MAX_BACKOFF_MS);
            debug!(
                track_id = %track_id,
                request_num,
                backoff_ms = sleep_ms,
                "sleeping per SABR NEXT_REQUEST_POLICY backoff"
            );
            let deadline = tokio::time::Instant::now() + Duration::from_millis(sleep_ms);
            let sleep_or_seek = async {
                loop {
                    {
                        let state = shared.lock();
                        if state.seek_target.is_some() && state.seek_epoch != seen_seek_epoch {
                            debug!(track_id = %track_id, "woke SABR backoff early for pending seek");
                            break;
                        }
                    }
                    let now = tokio::time::Instant::now();
                    if now >= deadline {
                        break;
                    }
                    let seek_wake = shared.seek_notify.notified();
                    tokio::select! {
                        () = tokio::time::sleep_until(deadline) => break,
                        () = seek_wake => {
                            // Re-check loop condition to ignore stale permits when seek_target is None.
                        }
                    }
                }
            };
            if run_cancellable(&cancel, sleep_or_seek).await.is_none() {
                break;
            }
        }
    }

    // Mandatory post-loop finalizer so blocked readers always wake cleanly.
    {
        let mut state = shared.lock();
        if !cancel.is_cancelled() && state.fatal_error.is_none() && !state.download_complete {
            if state.received_end > 0 {
                state.download_complete = true;
            } else {
                state.fatal_error = Some(SabrFatalError::Network(
                    "SABR stream finished without receiving audio data".to_owned(),
                ));
            }
        }
    }
    shared.ready_cv.notify_all();
}

fn format_hex_preview(data: &[u8], max_bytes: usize) -> String {
    use std::fmt::Write;
    let slice = &data[..data.len().min(max_bytes)];
    let mut out = String::with_capacity(slice.len().saturating_mul(2));
    for &b in slice {
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// Decodes standard (`+/`) or URL-safe (`-_`) base64, padded or unpadded.
fn decode_base64_flexible(input: &str) -> AudioResult<Vec<u8>> {
    let trimmed = input.trim();
    let stripped = trimmed.trim_end_matches('=');
    let bytes = stripped.as_bytes();
    if bytes.len() % 4 == 1 {
        return Err(AudioError::Network(
            "invalid base64 length in SABR parameter".to_owned(),
        ));
    }
    let mut out = Vec::with_capacity((bytes.len() / 4) * 3 + 2);
    let mut i = 0;
    while i < bytes.len() {
        let remaining = bytes.len() - i;
        let v0 = decode_b64_byte(bytes[i])?;
        let v1 = decode_b64_byte(bytes[i + 1])?;
        if remaining >= 4 {
            let v2 = decode_b64_byte(bytes[i + 2])?;
            let v3 = decode_b64_byte(bytes[i + 3])?;
            out.push((v0 << 2) | (v1 >> 4));
            out.push((v1 << 4) | (v2 >> 2));
            out.push((v2 << 6) | v3);
            i += 4;
        } else if remaining == 3 {
            let v2 = decode_b64_byte(bytes[i + 2])?;
            out.push((v0 << 2) | (v1 >> 4));
            out.push((v1 << 4) | (v2 >> 2));
            i += 3;
        } else {
            out.push((v0 << 2) | (v1 >> 4));
            i += 2;
        }
    }
    Ok(out)
}

fn decode_b64_byte(b: u8) -> AudioResult<u8> {
    match b {
        b'A'..=b'Z' => Ok(b - b'A'),
        b'a'..=b'z' => Ok(b - b'a' + 26),
        b'0'..=b'9' => Ok(b - b'0' + 52),
        b'+' | b'-' => Ok(62),
        b'/' | b'_' => Ok(63),
        _ => Err(AudioError::Network(format!(
            "invalid base64 byte 0x{b:02x} in SABR parameter"
        ))),
    }
}

/// Reads a YouTube UMP variable-length integer (1 to 5 bytes).
fn read_ump_varint(buf: &[u8], offset: &mut usize) -> Option<u32> {
    let b0 = *buf.get(*offset)?;
    if b0 < 128 {
        *offset = offset.checked_add(1)?;
        return Some(u32::from(b0));
    }
    if b0 < 192 {
        let next = offset.checked_add(2)?;
        let b1 = *buf.get(offset.checked_add(1)?)?;
        *offset = next;
        return Some(u32::from(b0 & 0x3F) + (u32::from(b1) << 6));
    }
    if b0 < 224 {
        let next = offset.checked_add(3)?;
        let b1 = *buf.get(offset.checked_add(1)?)?;
        let b2 = *buf.get(offset.checked_add(2)?)?;
        *offset = next;
        return Some(u32::from(b0 & 0x1F) + (u32::from(b1) << 5) + (u32::from(b2) << 13));
    }
    if b0 < 240 {
        let next = offset.checked_add(4)?;
        let b1 = *buf.get(offset.checked_add(1)?)?;
        let b2 = *buf.get(offset.checked_add(2)?)?;
        let b3 = *buf.get(offset.checked_add(3)?)?;
        *offset = next;
        return Some(
            u32::from(b0 & 0x0F)
                + (u32::from(b1) << 4)
                + (u32::from(b2) << 12)
                + (u32::from(b3) << 20),
        );
    }
    let next = offset.checked_add(5)?;
    let b1 = *buf.get(offset.checked_add(1)?)?;
    let b2 = *buf.get(offset.checked_add(2)?)?;
    let b3 = *buf.get(offset.checked_add(3)?)?;
    let b4 = *buf.get(offset.checked_add(4)?)?;
    *offset = next;
    Some(u32::from_le_bytes([b1, b2, b3, b4]))
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct MediaHeader {
    header_id: u32,
    itag: u32,
    start_range: Option<u64>,
    compression_algorithm: u32,
    is_init_seg: bool,
    sequence_number: u64,
    start_ms: u64,
    duration_ms: u64,
    content_length: Option<u64>,
    time_range: Option<TimeRange>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct NextRequestPolicy {
    backoff_time_ms: u64,
    playback_cookie: Option<Vec<u8>>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct FormatInitializationMetadata {
    itag: u32,
    end_time_ms: Option<u64>,
    end_segment_number: Option<u64>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct SabrRedirect {
    url: String,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct SabrError {
    error_type: String,
    code: i32,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct SabrContextUpdate {
    context_type: i32,
    scope: i32,
    value: Vec<u8>,
    send_by_default: bool,
    write_policy: i32,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct SabrContextSendingPolicy {
    start_policy: Vec<i32>,
    stop_policy: Vec<i32>,
    discard_policy: Vec<i32>,
}

#[derive(Debug)]
struct ActiveSegment {
    header: MediaHeader,
    buf: BytesMut,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CompletedMediaSegment {
    header: MediaHeader,
    data: Bytes,
}

#[derive(Debug, Default)]
struct ParsedUmpResponse {
    ump_part_ids: Vec<u32>,
    control_part_hex: Vec<(u32, usize, String)>,
    segments: Vec<CompletedMediaSegment>,
    next_request_policy: Option<NextRequestPolicy>,
    format_init_metadata: Vec<FormatInitializationMetadata>,
    sabr_redirect: Option<SabrRedirect>,
    sabr_error: Option<SabrError>,
    sabr_context_updates: Vec<SabrContextUpdate>,
    sabr_context_sending_policies: Vec<SabrContextSendingPolicy>,
    stream_protection_status: Option<i32>,
}

fn parse_ump_response(buf: &[u8]) -> ParsedUmpResponse {
    let mut parsed = ParsedUmpResponse::default();
    let mut active_segments: HashMap<u32, ActiveSegment> = HashMap::new();
    let mut offset = 0usize;

    while offset < buf.len() {
        let Some(part_type) = read_ump_varint(buf, &mut offset) else {
            break;
        };
        let Some(part_size_u32) = read_ump_varint(buf, &mut offset) else {
            break;
        };
        let part_size = part_size_u32 as usize;
        let Some(part_end) = offset.checked_add(part_size) else {
            break;
        };
        let Some(payload) = buf.get(offset..part_end) else {
            break;
        };
        offset = part_end;
        parsed.ump_part_ids.push(part_type);
        if tracing::enabled!(tracing::Level::DEBUG)
            && !matches!(
                part_type,
                UMP_PART_MEDIA_HEADER | UMP_PART_MEDIA | UMP_PART_MEDIA_END
            )
        {
            parsed.control_part_hex.push((
                part_type,
                payload.len(),
                format_hex_preview(payload, 32),
            ));
        }

        match part_type {
            UMP_PART_MEDIA_HEADER => {
                let header = decode_media_header(payload);
                active_segments.insert(
                    header.header_id,
                    ActiveSegment {
                        header,
                        buf: BytesMut::new(),
                    },
                );
            }
            UMP_PART_MEDIA => {
                let mut pos = 0usize;
                if let Some(header_id) = read_ump_varint(payload, &mut pos)
                    && let Some(rest) = payload.get(pos..)
                    && let Some(active) = active_segments.get_mut(&header_id)
                {
                    active.buf.extend_from_slice(rest);
                }
            }
            UMP_PART_MEDIA_END => {
                let mut pos = 0usize;
                if let Some(header_id) = read_ump_varint(payload, &mut pos)
                    && let Some(active) = active_segments.remove(&header_id)
                {
                    parsed.segments.push(CompletedMediaSegment {
                        header: active.header,
                        data: active.buf.freeze(),
                    });
                }
            }
            UMP_PART_NEXT_REQUEST_POLICY => {
                parsed.next_request_policy = Some(decode_next_request_policy(payload));
            }
            UMP_PART_FORMAT_INIT_METADATA => {
                parsed
                    .format_init_metadata
                    .push(decode_format_init_metadata(payload));
            }
            UMP_PART_SABR_REDIRECT => {
                parsed.sabr_redirect = Some(decode_sabr_redirect(payload));
            }
            UMP_PART_SABR_ERROR => {
                parsed.sabr_error = Some(decode_sabr_error(payload));
            }
            UMP_PART_SABR_CONTEXT_UPDATE => {
                parsed
                    .sabr_context_updates
                    .push(decode_sabr_context_update(payload));
            }
            UMP_PART_STREAM_PROTECTION_STATUS => {
                parsed.stream_protection_status = Some(decode_stream_protection_status(payload));
            }
            UMP_PART_SABR_CONTEXT_SENDING_POLICY => {
                parsed
                    .sabr_context_sending_policies
                    .push(decode_sabr_context_sending_policy(payload));
            }
            _ => {}
        }
    }

    if !active_segments.is_empty() {
        let mut remaining: Vec<(u32, ActiveSegment)> = active_segments.into_iter().collect();
        remaining.sort_by_key(|(id, _)| *id);
        for (_, active) in remaining {
            if !active.buf.is_empty() {
                parsed.segments.push(CompletedMediaSegment {
                    header: active.header,
                    data: active.buf.freeze(),
                });
            }
        }
    }

    parsed
}

// --- Protobuf wire format encoder ---

fn pb_write_varint(out: &mut Vec<u8>, mut value: u64) {
    loop {
        let mut byte = (value & 0x7F) as u8;
        value >>= 7;
        if value != 0 {
            byte |= 0x80;
            out.push(byte);
        } else {
            out.push(byte);
            break;
        }
    }
}

fn pb_write_tag(out: &mut Vec<u8>, field_number: u32, wire_type: u8) {
    let tag = (u64::from(field_number) << 3) | u64::from(wire_type);
    pb_write_varint(out, tag);
}

fn pb_write_varint_field(out: &mut Vec<u8>, field_number: u32, value: u64) {
    pb_write_tag(out, field_number, 0);
    pb_write_varint(out, value);
}

fn pb_write_bytes_field(out: &mut Vec<u8>, field_number: u32, data: &[u8]) {
    pb_write_tag(out, field_number, 2);
    pb_write_varint(out, data.len() as u64);
    out.extend_from_slice(data);
}

fn encode_format_id(params: &SabrStreamParams) -> Vec<u8> {
    let mut buf = Vec::new();
    pb_write_varint_field(&mut buf, 1, u64::from(params.itag));
    if params.last_modified != 0 {
        pb_write_varint_field(&mut buf, 2, params.last_modified);
    }
    if let Some(ref xtags) = params.xtags
        && !xtags.is_empty()
    {
        pb_write_bytes_field(&mut buf, 3, xtags.as_bytes());
    }
    buf
}

fn encode_time_range(tr: TimeRange) -> Vec<u8> {
    let mut buf = Vec::new();
    pb_write_varint_field(&mut buf, 1, tr.start_ticks);
    pb_write_varint_field(&mut buf, 2, tr.duration_ticks);
    pb_write_varint_field(&mut buf, 3, u64::from(tr.timescale));
    buf
}

#[allow(clippy::too_many_arguments)]
fn encode_abr_request(
    params: &SabrStreamParams,
    ustreamer_config: &[u8],
    po_token: Option<&[u8]>,
    playback_cookie: &[u8],
    sabr_contexts: &BTreeMap<i32, Vec<u8>>,
    active_sabr_context_types: &BTreeSet<i32>,
    buffered_range: Option<&BufferedRangeProto>,
    init_received: bool,
    player_time_ms: u64,
) -> Vec<u8> {
    let mut req = Vec::new();

    // Field 1: ClientAbrState
    let mut client_abr_state = Vec::new();
    pb_write_varint_field(&mut client_abr_state, 23, DEFAULT_BANDWIDTH_ESTIMATE);
    pb_write_varint_field(&mut client_abr_state, 28, player_time_ms);
    pb_write_varint_field(&mut client_abr_state, 40, ENABLED_TRACK_TYPES_AUDIO_ONLY);
    pb_write_varint_field(&mut client_abr_state, 44, 0);
    pb_write_varint_field(&mut client_abr_state, 46, 0);
    pb_write_bytes_field(&mut req, 1, &client_abr_state);

    let format_id = encode_format_id(params);

    // Field 2: initialization_format_ids (only after init segment has been received)
    if init_received {
        pb_write_bytes_field(&mut req, 2, &format_id);
    }

    // Field 3: buffered_ranges
    if let Some(br) = buffered_range
        && br.end_segment_index >= 1
    {
        let mut br_buf = Vec::new();
        pb_write_bytes_field(&mut br_buf, 1, &format_id);
        pb_write_varint_field(&mut br_buf, 2, br.start_time_ms);
        pb_write_varint_field(&mut br_buf, 3, br.duration_ms);
        pb_write_varint_field(&mut br_buf, 4, br.start_segment_index);
        pb_write_varint_field(&mut br_buf, 5, br.end_segment_index);
        if let Some(tr) = br.time_range
            && tr.timescale > 0
        {
            let tr_bytes = encode_time_range(tr);
            pb_write_bytes_field(&mut br_buf, 6, &tr_bytes);
        }
        pb_write_bytes_field(&mut req, 3, &br_buf);
    }

    // Field 5: video_playback_ustreamer_config
    if !ustreamer_config.is_empty() {
        pb_write_bytes_field(&mut req, 5, ustreamer_config);
    }

    // Field 16: selected_audio_format_ids / preferred_audio_format_ids
    pb_write_bytes_field(&mut req, 16, &format_id);

    // Field 19: StreamerContext
    let mut client_info = Vec::new();
    pb_write_varint_field(&mut client_info, 16, params.client_name as u64);
    if !params.client_version.is_empty() {
        pb_write_bytes_field(&mut client_info, 17, params.client_version.as_bytes());
    }
    let mut streamer_context = Vec::new();
    pb_write_bytes_field(&mut streamer_context, 1, &client_info);
    if let Some(tok) = po_token
        && !tok.is_empty()
    {
        pb_write_bytes_field(&mut streamer_context, 2, tok);
    }
    if !playback_cookie.is_empty() {
        pb_write_bytes_field(&mut streamer_context, 3, playback_cookie);
    }
    for &context_type in active_sabr_context_types {
        if let Some(value) = sabr_contexts.get(&context_type) {
            let mut ctx_buf = Vec::new();
            pb_write_varint_field(&mut ctx_buf, 1, context_type as u64);
            pb_write_bytes_field(&mut ctx_buf, 2, value);
            pb_write_bytes_field(&mut streamer_context, 5, &ctx_buf);
        }
    }
    pb_write_bytes_field(&mut req, 19, &streamer_context);

    req
}

// --- Protobuf wire format decoder ---

fn pb_read_varint(buf: &[u8], offset: &mut usize) -> Option<u64> {
    let mut result: u64 = 0;
    let mut shift: u32 = 0;
    while shift < 64 {
        let byte = *buf.get(*offset)?;
        *offset = offset.checked_add(1)?;
        if shift == 63 && byte > 1 {
            return None;
        }
        result |= u64::from(byte & 0x7F) << shift;
        if (byte & 0x80) == 0 {
            return Some(result);
        }
        shift += 7;
    }
    None
}

fn pb_read_bytes<'a>(buf: &'a [u8], offset: &mut usize) -> Option<&'a [u8]> {
    let len_u64 = pb_read_varint(buf, offset)?;
    let len = usize::try_from(len_u64).ok()?;
    let end = offset.checked_add(len)?;
    let slice = buf.get(*offset..end)?;
    *offset = end;
    Some(slice)
}

fn pb_skip_field(buf: &[u8], offset: &mut usize, wire_type: u8) -> Option<()> {
    match wire_type {
        0 => {
            pb_read_varint(buf, offset)?;
            Some(())
        }
        1 => {
            let end = offset.checked_add(8)?;
            if end > buf.len() {
                return None;
            }
            *offset = end;
            Some(())
        }
        2 => {
            pb_read_bytes(buf, offset)?;
            Some(())
        }
        5 => {
            let end = offset.checked_add(4)?;
            if end > buf.len() {
                return None;
            }
            *offset = end;
            Some(())
        }
        _ => None,
    }
}

fn decode_time_range(buf: &[u8]) -> TimeRange {
    let mut tr = TimeRange::default();
    let mut offset = 0usize;
    while offset < buf.len() {
        let Some(tag) = pb_read_varint(buf, &mut offset) else {
            break;
        };
        let field = (tag >> 3) as u32;
        let wire = (tag & 0x07) as u8;
        match (field, wire) {
            (1, 0) => {
                let Some(v) = pb_read_varint(buf, &mut offset) else {
                    break;
                };
                tr.start_ticks = v;
            }
            (2, 0) => {
                let Some(v) = pb_read_varint(buf, &mut offset) else {
                    break;
                };
                tr.duration_ticks = v;
            }
            (3, 0) => {
                let Some(v) = pb_read_varint(buf, &mut offset) else {
                    break;
                };
                tr.timescale = v as u32;
            }
            _ => {
                if pb_skip_field(buf, &mut offset, wire).is_none() {
                    break;
                }
            }
        }
    }
    tr
}

fn decode_media_header(buf: &[u8]) -> MediaHeader {
    let mut hdr = MediaHeader::default();
    let mut offset = 0usize;
    while offset < buf.len() {
        let Some(tag) = pb_read_varint(buf, &mut offset) else {
            break;
        };
        let field = (tag >> 3) as u32;
        let wire = (tag & 0x07) as u8;
        match (field, wire) {
            (1, 0) => {
                let Some(v) = pb_read_varint(buf, &mut offset) else {
                    break;
                };
                hdr.header_id = v as u32;
            }
            (3, 0) => {
                let Some(v) = pb_read_varint(buf, &mut offset) else {
                    break;
                };
                hdr.itag = v as u32;
            }
            (6, 0) => {
                let Some(v) = pb_read_varint(buf, &mut offset) else {
                    break;
                };
                hdr.start_range = Some(v);
            }
            (7, 0) => {
                let Some(v) = pb_read_varint(buf, &mut offset) else {
                    break;
                };
                hdr.compression_algorithm = v as u32;
            }
            (8, 0) => {
                let Some(v) = pb_read_varint(buf, &mut offset) else {
                    break;
                };
                hdr.is_init_seg = v != 0;
            }
            (9, 0) => {
                let Some(v) = pb_read_varint(buf, &mut offset) else {
                    break;
                };
                hdr.sequence_number = v;
            }
            (11, 0) => {
                let Some(v) = pb_read_varint(buf, &mut offset) else {
                    break;
                };
                hdr.start_ms = v;
            }
            (12, 0) => {
                let Some(v) = pb_read_varint(buf, &mut offset) else {
                    break;
                };
                hdr.duration_ms = v;
            }
            (14, 0) => {
                let Some(v) = pb_read_varint(buf, &mut offset) else {
                    break;
                };
                hdr.content_length = Some(v);
            }
            (15, 2) => {
                let Some(raw) = pb_read_bytes(buf, &mut offset) else {
                    break;
                };
                hdr.time_range = Some(decode_time_range(raw));
            }
            _ => {
                if pb_skip_field(buf, &mut offset, wire).is_none() {
                    break;
                }
            }
        }
    }
    hdr
}

fn decode_next_request_policy(buf: &[u8]) -> NextRequestPolicy {
    let mut policy = NextRequestPolicy::default();
    let mut offset = 0usize;
    while offset < buf.len() {
        let Some(tag) = pb_read_varint(buf, &mut offset) else {
            break;
        };
        let field = (tag >> 3) as u32;
        let wire = (tag & 0x07) as u8;
        match (field, wire) {
            (4, 0) => {
                let Some(v) = pb_read_varint(buf, &mut offset) else {
                    break;
                };
                policy.backoff_time_ms = v;
            }
            (7, 2) => {
                let Some(raw) = pb_read_bytes(buf, &mut offset) else {
                    break;
                };
                policy.playback_cookie = Some(raw.to_vec());
            }
            _ => {
                if pb_skip_field(buf, &mut offset, wire).is_none() {
                    break;
                }
            }
        }
    }
    policy
}

fn decode_format_id_itag(buf: &[u8]) -> u32 {
    let mut itag = 0u32;
    let mut offset = 0usize;
    while offset < buf.len() {
        let Some(tag) = pb_read_varint(buf, &mut offset) else {
            break;
        };
        let field = (tag >> 3) as u32;
        let wire = (tag & 0x07) as u8;
        match (field, wire) {
            (1, 0) => {
                let Some(v) = pb_read_varint(buf, &mut offset) else {
                    break;
                };
                itag = v as u32;
            }
            _ => {
                if pb_skip_field(buf, &mut offset, wire).is_none() {
                    break;
                }
            }
        }
    }
    itag
}

fn decode_format_init_metadata(buf: &[u8]) -> FormatInitializationMetadata {
    let mut meta = FormatInitializationMetadata::default();
    let mut offset = 0usize;
    while offset < buf.len() {
        let Some(tag) = pb_read_varint(buf, &mut offset) else {
            break;
        };
        let field = (tag >> 3) as u32;
        let wire = (tag & 0x07) as u8;
        match (field, wire) {
            (2, 2) => {
                let Some(raw) = pb_read_bytes(buf, &mut offset) else {
                    break;
                };
                meta.itag = decode_format_id_itag(raw);
            }
            (3, 0) => {
                let Some(v) = pb_read_varint(buf, &mut offset) else {
                    break;
                };
                meta.end_time_ms = Some(v);
            }
            (4, 0) => {
                let Some(v) = pb_read_varint(buf, &mut offset) else {
                    break;
                };
                meta.end_segment_number = Some(v);
            }
            _ => {
                if pb_skip_field(buf, &mut offset, wire).is_none() {
                    break;
                }
            }
        }
    }
    meta
}

fn decode_sabr_redirect(buf: &[u8]) -> SabrRedirect {
    let mut redirect = SabrRedirect::default();
    let mut offset = 0usize;
    while offset < buf.len() {
        let Some(tag) = pb_read_varint(buf, &mut offset) else {
            break;
        };
        let field = (tag >> 3) as u32;
        let wire = (tag & 0x07) as u8;
        match (field, wire) {
            (1, 2) => {
                let Some(raw) = pb_read_bytes(buf, &mut offset) else {
                    break;
                };
                redirect.url = String::from_utf8_lossy(raw).into_owned();
            }
            _ => {
                if pb_skip_field(buf, &mut offset, wire).is_none() {
                    break;
                }
            }
        }
    }
    redirect
}

fn decode_sabr_error(buf: &[u8]) -> SabrError {
    let mut err = SabrError::default();
    let mut offset = 0usize;
    while offset < buf.len() {
        let Some(tag) = pb_read_varint(buf, &mut offset) else {
            break;
        };
        let field = (tag >> 3) as u32;
        let wire = (tag & 0x07) as u8;
        match (field, wire) {
            (1, 2) => {
                let Some(raw) = pb_read_bytes(buf, &mut offset) else {
                    break;
                };
                err.error_type = String::from_utf8_lossy(raw).into_owned();
            }
            (2, 0) => {
                let Some(v) = pb_read_varint(buf, &mut offset) else {
                    break;
                };
                err.code = v as i32;
            }
            _ => {
                if pb_skip_field(buf, &mut offset, wire).is_none() {
                    break;
                }
            }
        }
    }
    err
}

fn pb_read_packed_i32s(buf: &[u8], out: &mut Vec<i32>) {
    let mut offset = 0usize;
    while offset < buf.len() {
        let Some(v) = pb_read_varint(buf, &mut offset) else {
            break;
        };
        out.push(v as i32);
    }
}

fn decode_sabr_context_update(buf: &[u8]) -> SabrContextUpdate {
    let mut update = SabrContextUpdate::default();
    let mut offset = 0usize;
    while offset < buf.len() {
        let Some(tag) = pb_read_varint(buf, &mut offset) else {
            break;
        };
        let field = (tag >> 3) as u32;
        let wire = (tag & 0x07) as u8;
        match (field, wire) {
            (1, 0) => {
                let Some(v) = pb_read_varint(buf, &mut offset) else {
                    break;
                };
                update.context_type = v as i32;
            }
            (2, 0) => {
                let Some(v) = pb_read_varint(buf, &mut offset) else {
                    break;
                };
                update.scope = v as i32;
            }
            (3, 2) => {
                let Some(raw) = pb_read_bytes(buf, &mut offset) else {
                    break;
                };
                update.value = raw.to_vec();
            }
            (4, 0) => {
                let Some(v) = pb_read_varint(buf, &mut offset) else {
                    break;
                };
                update.send_by_default = v != 0;
            }
            (5, 0) => {
                let Some(v) = pb_read_varint(buf, &mut offset) else {
                    break;
                };
                update.write_policy = v as i32;
            }
            _ => {
                if pb_skip_field(buf, &mut offset, wire).is_none() {
                    break;
                }
            }
        }
    }
    update
}

fn decode_sabr_context_sending_policy(buf: &[u8]) -> SabrContextSendingPolicy {
    let mut policy = SabrContextSendingPolicy::default();
    let mut offset = 0usize;
    while offset < buf.len() {
        let Some(tag) = pb_read_varint(buf, &mut offset) else {
            break;
        };
        let field = (tag >> 3) as u32;
        let wire = (tag & 0x07) as u8;
        match (field, wire) {
            (1, 0) => {
                let Some(v) = pb_read_varint(buf, &mut offset) else {
                    break;
                };
                policy.start_policy.push(v as i32);
            }
            (1, 2) => {
                let Some(raw) = pb_read_bytes(buf, &mut offset) else {
                    break;
                };
                pb_read_packed_i32s(raw, &mut policy.start_policy);
            }
            (2, 0) => {
                let Some(v) = pb_read_varint(buf, &mut offset) else {
                    break;
                };
                policy.stop_policy.push(v as i32);
            }
            (2, 2) => {
                let Some(raw) = pb_read_bytes(buf, &mut offset) else {
                    break;
                };
                pb_read_packed_i32s(raw, &mut policy.stop_policy);
            }
            (3, 0) => {
                let Some(v) = pb_read_varint(buf, &mut offset) else {
                    break;
                };
                policy.discard_policy.push(v as i32);
            }
            (3, 2) => {
                let Some(raw) = pb_read_bytes(buf, &mut offset) else {
                    break;
                };
                pb_read_packed_i32s(raw, &mut policy.discard_policy);
            }
            _ => {
                if pb_skip_field(buf, &mut offset, wire).is_none() {
                    break;
                }
            }
        }
    }
    policy
}

fn decode_stream_protection_status(buf: &[u8]) -> i32 {
    let mut status = 0i32;
    let mut offset = 0usize;
    while offset < buf.len() {
        let Some(tag) = pb_read_varint(buf, &mut offset) else {
            break;
        };
        let field = (tag >> 3) as u32;
        let wire = (tag & 0x07) as u8;
        match (field, wire) {
            (1, 0) => {
                let Some(v) = pb_read_varint(buf, &mut offset) else {
                    break;
                };
                status = v as i32;
            }
            _ => {
                if pb_skip_field(buf, &mut offset, wire).is_none() {
                    break;
                }
            }
        }
    }
    status
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::thread;

    use super::*;

    fn write_ump_varint(out: &mut Vec<u8>, value: u32) {
        if value < 128 {
            out.push(value as u8);
        } else if value < 16_384 {
            out.push(0x80 | ((value & 0x3F) as u8));
            out.push((value >> 6) as u8);
        } else if value < 2_097_152 {
            out.push(0xC0 | ((value & 0x1F) as u8));
            out.push(((value >> 5) & 0xFF) as u8);
            out.push((value >> 13) as u8);
        } else if value < 268_435_456 {
            out.push(0xE0 | ((value & 0x0F) as u8));
            out.push(((value >> 4) & 0xFF) as u8);
            out.push(((value >> 12) & 0xFF) as u8);
            out.push((value >> 20) as u8);
        } else {
            out.push(0xF0);
            out.extend_from_slice(&value.to_le_bytes());
        }
    }

    fn write_ump_part(out: &mut Vec<u8>, part_type: u32, payload: &[u8]) {
        write_ump_varint(out, part_type);
        write_ump_varint(out, payload.len() as u32);
        out.extend_from_slice(payload);
    }

    #[test]
    fn ump_varint_decodes_all_five_widths() {
        let cases: [u32; 7] = [
            0,
            127,
            128,
            16_383,
            16_384,
            2_097_152,
            300_000_000,
        ];
        for &val in &cases {
            let mut encoded = Vec::new();
            write_ump_varint(&mut encoded, val);
            let mut offset = 0usize;
            let decoded = read_ump_varint(&encoded, &mut offset);
            assert_eq!(decoded, Some(val));
            assert_eq!(offset, encoded.len());
        }
        // Truncated 5-byte varint must return None without panicking.
        let mut trunc_off = 0usize;
        assert_eq!(read_ump_varint(&[0xF0, 0x01, 0x02], &mut trunc_off), None);
    }

    #[test]
    fn base64_flexible_decodes_standard_and_urlsafe_padded_and_unpadded() -> AudioResult<()> {
        assert_eq!(decode_base64_flexible("SGVsbG8=")?, b"Hello");
        assert_eq!(decode_base64_flexible("SGVsbG8")?, b"Hello");
        assert_eq!(decode_base64_flexible("  +/8=  ")?, vec![0xFB, 0xFF]);
        assert_eq!(decode_base64_flexible("-_8")?, vec![0xFB, 0xFF]);
        assert_eq!(decode_base64_flexible("")?, Vec::<u8>::new());
        assert!(decode_base64_flexible("A").is_err());
        assert!(decode_base64_flexible("SGVs!G8=").is_err());
        Ok(())
    }

    #[test]
    fn abr_request_protobuf_encodes_expected_fields() {
        let params = SabrStreamParams {
            abr_url: "https://example.invalid/videoplayback".to_owned(),
            ustreamer_config: "AQID".to_owned(),
            po_token: Some("BAUG".to_owned()),
            itag: 251,
            last_modified: 1_700_000_000_000,
            xtags: Some("acont=original".to_owned()),
            client_name: 1,
            client_version: "2.20261001.00.00".to_owned(),
        };
        let buffered = BufferedRangeProto {
            start_time_ms: 0,
            duration_ms: 10_000,
            start_segment_index: 1,
            end_segment_index: 2,
            time_range: Some(TimeRange {
                start_ticks: 0,
                duration_ticks: 480_000,
                timescale: 48_000,
            }),
        };
        let parse_fields = |encoded: &[u8]| {
            let mut offset = 0usize;
            let mut saw_abr_state = false;
            let mut saw_init_format_id = false;
            let mut saw_audio_format_id = false;
            let mut saw_buffered = false;
            let mut saw_ustreamer = false;
            let mut saw_streamer_ctx = false;

            while offset < encoded.len() {
                let Some(tag) = pb_read_varint(encoded, &mut offset) else {
                    break;
                };
                let field = (tag >> 3) as u32;
                let wire = (tag & 0x07) as u8;
                assert_eq!(wire, 2);
                let Some(raw) = pb_read_bytes(encoded, &mut offset) else {
                    break;
                };
                match field {
                    1 => {
                        saw_abr_state = true;
                        assert!(!raw.is_empty());
                    }
                    2 => {
                        saw_init_format_id = true;
                        assert_eq!(decode_format_id_itag(raw), 251);
                    }
                    3 => {
                        saw_buffered = true;
                        assert!(!raw.is_empty());
                    }
                    5 => {
                        saw_ustreamer = true;
                        assert_eq!(raw, &[1, 2, 3]);
                    }
                    16 => {
                        saw_audio_format_id = true;
                        assert_eq!(decode_format_id_itag(raw), 251);
                    }
                    19 => {
                        saw_streamer_ctx = true;
                        assert!(!raw.is_empty());
                    }
                    _ => {}
                }
            }
            (
                saw_abr_state,
                saw_init_format_id,
                saw_audio_format_id,
                saw_buffered,
                saw_ustreamer,
                saw_streamer_ctx,
            )
        };

        let empty_contexts = BTreeMap::new();
        let empty_active = BTreeSet::new();

        // Before init segment: field 16 carries the audio FormatId and field 2 is omitted.
        let initial = encode_abr_request(
            &params,
            &[1, 2, 3],
            Some(&[4, 5, 6]),
            &[],
            &empty_contexts,
            &empty_active,
            None,
            false,
            0,
        );
        let (abr, init_fmt, audio_fmt, buf, ustr, ctx) = parse_fields(&initial);
        assert!(abr);
        assert!(!init_fmt);
        assert!(audio_fmt);
        assert!(!buf);
        assert!(ustr);
        assert!(ctx);

        // After init segment: both field 16 and field 2 carry the audio FormatId.
        let follow_up = encode_abr_request(
            &params,
            &[1, 2, 3],
            Some(&[4, 5, 6]),
            &[9, 8, 7],
            &empty_contexts,
            &empty_active,
            Some(&buffered),
            true,
            buffered.end_time_ms(),
        );
        let (abr, init_fmt, audio_fmt, buf, ustr, ctx) = parse_fields(&follow_up);
        assert!(abr);
        assert!(init_fmt);
        assert!(audio_fmt);
        assert!(buf);
        assert!(ustr);
        assert!(ctx);
    }

    #[test]
    fn ump_parser_extracts_media_header_media_next_policy_and_format_init() {
        let mut ump = Vec::new();
        let header_id: u32 = 300; // >= 128 to exercise multi-byte UMP varint header_id

        // Part 20: MediaHeader
        let mut mh = Vec::new();
        pb_write_varint_field(&mut mh, 1, u64::from(header_id));
        pb_write_varint_field(&mut mh, 3, 251);
        pb_write_varint_field(&mut mh, 6, 0);
        pb_write_varint_field(&mut mh, 8, 1);
        pb_write_varint_field(&mut mh, 9, 0);
        pb_write_varint_field(&mut mh, 14, 1024);
        write_ump_part(&mut ump, UMP_PART_MEDIA_HEADER, &mh);

        // Part 21: Media (split into two chunks)
        let mut m1 = Vec::new();
        write_ump_varint(&mut m1, header_id);
        m1.extend_from_slice(b"hello ");
        write_ump_part(&mut ump, UMP_PART_MEDIA, &m1);

        let mut m2 = Vec::new();
        write_ump_varint(&mut m2, header_id);
        m2.extend_from_slice(b"world");
        write_ump_part(&mut ump, UMP_PART_MEDIA, &m2);

        // Part 22: MediaEnd
        let mut mend = Vec::new();
        write_ump_varint(&mut mend, header_id);
        write_ump_part(&mut ump, UMP_PART_MEDIA_END, &mend);

        // Part 35: NextRequestPolicy (field 4 = backoff_time_ms, field 7 = playback_cookie)
        let mut nrp = Vec::new();
        pb_write_varint_field(&mut nrp, 4, 250);
        pb_write_bytes_field(&mut nrp, 7, b"cookie-abc");
        write_ump_part(&mut ump, UMP_PART_NEXT_REQUEST_POLICY, &nrp);

        // Part 42: FormatInitializationMetadata
        let mut fmt_id = Vec::new();
        pb_write_varint_field(&mut fmt_id, 1, 251);
        let mut fim = Vec::new();
        pb_write_bytes_field(&mut fim, 2, &fmt_id);
        pb_write_varint_field(&mut fim, 3, 180_000);
        pb_write_varint_field(&mut fim, 4, 18);
        write_ump_part(&mut ump, UMP_PART_FORMAT_INIT_METADATA, &fim);

        let parsed = parse_ump_response(&ump);
        assert_eq!(parsed.segments.len(), 1);
        assert_eq!(parsed.segments[0].header.header_id, header_id);
        assert_eq!(parsed.segments[0].header.itag, 251);
        assert!(parsed.segments[0].header.is_init_seg);
        assert_eq!(parsed.segments[0].header.content_length, Some(1024));
        assert_eq!(&parsed.segments[0].data[..], b"hello world");

        assert_eq!(
            parsed.next_request_policy,
            Some(NextRequestPolicy {
                backoff_time_ms: 250,
                playback_cookie: Some(b"cookie-abc".to_vec()),
            })
        );
        assert_eq!(parsed.format_init_metadata.len(), 1);
        assert_eq!(parsed.format_init_metadata[0].itag, 251);
        assert_eq!(parsed.format_init_metadata[0].end_time_ms, Some(180_000));
        assert_eq!(parsed.format_init_metadata[0].end_segment_number, Some(18));

        // Verify live YouTube NextRequestPolicy payload: field 4 = 4800ms, field 7 = empty.
        let live_nrp = decode_next_request_policy(&[0x20, 0xc0, 0x25, 0x3a, 0x00]);
        assert_eq!(live_nrp.backoff_time_ms, 4800);
        assert_eq!(live_nrp.playback_cookie, Some(Vec::new()));
    }

    #[test]
    fn disjoint_chunk_insert_handles_overlaps_and_contiguity() {
        let mut state = SabrBufferState::new(Some(10), None);
        state.insert_chunk(0, Bytes::from_static(b"0123"));
        state.insert_chunk(6, Bytes::from_static(b"6789"));
        assert!(!is_contiguous_from_zero(&state.chunks, 10));
        assert_eq!(state.cached_bytes, 8);

        // Insert overlapping both predecessor [0..4) and successor [6..10).
        state.insert_chunk(2, Bytes::from_static(b"XX45YY"));
        assert!(is_contiguous_from_zero(&state.chunks, 10));
        assert_eq!(state.cached_bytes, 10);

        // Verify strictly disjoint intervals and original bytes preserved where already cached.
        let mut prev_end = 0u64;
        let mut assembled = Vec::new();
        for (&start, data) in &state.chunks {
            assert!(start >= prev_end);
            prev_end = start + data.len() as u64;
            assembled.extend_from_slice(data);
        }
        assert_eq!(&assembled[..], b"0123456789");

        // Subsuming an interior chunk.
        let mut state2 = SabrBufferState::new(Some(8), None);
        state2.insert_chunk(2, Bytes::from_static(b"ab"));
        state2.insert_chunk(0, Bytes::from_static(b"012345"));
        assert_eq!(state2.cached_bytes, 6);
        assert!(is_contiguous_from_zero(&state2.chunks, 6));
    }

    #[test]
    fn sabr_stream_reads_and_seeks_across_synthetic_ump_server() -> AudioResult<()> {
        let init_bytes: Vec<u8> = (0u8..64).collect();
        let seg1_bytes: Vec<u8> = (64u8..192).collect();
        let seg2_bytes: Vec<u8> = (192u8..=255).collect();
        let mut expected = Vec::new();
        expected.extend_from_slice(&init_bytes);
        expected.extend_from_slice(&seg1_bytes);
        expected.extend_from_slice(&seg2_bytes);
        let total_len = expected.len() as u64;

        let build_ump_segment = |header_id: u32,
                                 start_range: u64,
                                 is_init: bool,
                                 seq: u64,
                                 payload: &[u8],
                                 include_fim: bool|
         -> Vec<u8> {
            let mut ump = Vec::new();
            if include_fim {
                let mut fmt_id = Vec::new();
                pb_write_varint_field(&mut fmt_id, 1, 251);
                let mut fim = Vec::new();
                pb_write_bytes_field(&mut fim, 2, &fmt_id);
                pb_write_varint_field(&mut fim, 4, 2);
                write_ump_part(&mut ump, UMP_PART_FORMAT_INIT_METADATA, &fim);
            }
            let mut mh = Vec::new();
            pb_write_varint_field(&mut mh, 1, u64::from(header_id));
            pb_write_varint_field(&mut mh, 3, 251);
            pb_write_varint_field(&mut mh, 6, start_range);
            if is_init {
                pb_write_varint_field(&mut mh, 8, 1);
            }
            pb_write_varint_field(&mut mh, 9, seq);
            pb_write_varint_field(&mut mh, 12, 5_000);
            pb_write_varint_field(&mut mh, 14, total_len);
            write_ump_part(&mut ump, UMP_PART_MEDIA_HEADER, &mh);

            let mut media = Vec::new();
            write_ump_varint(&mut media, header_id);
            media.extend_from_slice(payload);
            write_ump_part(&mut ump, UMP_PART_MEDIA, &media);

            let mut mend = Vec::new();
            write_ump_varint(&mut mend, header_id);
            write_ump_part(&mut ump, UMP_PART_MEDIA_END, &mend);
            ump
        };

        let resp0 = {
            let mut r = build_ump_segment(1, 0, true, 0, &init_bytes, true);
            r.extend_from_slice(&build_ump_segment(
                2,
                init_bytes.len() as u64,
                false,
                1,
                &seg1_bytes,
                false,
            ));
            r
        };
        let resp1 = build_ump_segment(
            3,
            (init_bytes.len() + seg1_bytes.len()) as u64,
            false,
            2,
            &seg2_bytes,
            false,
        );

        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?;
        listener.set_nonblocking(true)?;
        let stop = Arc::new(AtomicBool::new(false));
        let stop_srv = Arc::clone(&stop);
        let req_count = Arc::new(AtomicUsize::new(0));
        let req_count_srv = Arc::clone(&req_count);

        let srv = thread::spawn(move || {
            while !stop_srv.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((mut conn, _)) => {
                        let _ = conn.set_nonblocking(false);
                        let _ = conn.set_read_timeout(Some(Duration::from_secs(2)));
                        let mut req_buf = Vec::new();
                        let mut tmp = [0u8; 1024];
                        let mut header_end = None;
                        while header_end.is_none() {
                            match conn.read(&mut tmp) {
                                Ok(0) | Err(_) => break,
                                Ok(n) => {
                                    req_buf.extend_from_slice(&tmp[..n]);
                                    if let Some(pos) =
                                        req_buf.windows(4).position(|w| w == b"\r\n\r\n")
                                    {
                                        header_end = Some(pos + 4);
                                    }
                                }
                            }
                        }
                        if let Some(h_end) = header_end {
                            let hdr_text = String::from_utf8_lossy(&req_buf[..h_end]);
                            let content_len = hdr_text
                                .lines()
                                .find_map(|line| {
                                    let (k, v) = line.split_once(':')?;
                                    if k.trim().eq_ignore_ascii_case("content-length") {
                                        v.trim().parse::<usize>().ok()
                                    } else {
                                        None
                                    }
                                })
                                .unwrap_or(0);
                            while req_buf.len().saturating_sub(h_end) < content_len {
                                match conn.read(&mut tmp) {
                                    Ok(0) | Err(_) => break,
                                    Ok(n) => req_buf.extend_from_slice(&tmp[..n]),
                                }
                            }
                        }

                        let idx = req_count_srv.fetch_add(1, Ordering::AcqRel);
                        let body = match idx {
                            0 => &resp0[..],
                            1 => &resp1[..],
                            _ => &[][..],
                        };
                        let header = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/vnd.yt-ump\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = conn.write_all(header.as_bytes());
                        let _ = conn.write_all(body);
                    }
                    Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .map_err(AudioError::Io)?;
        let client = Client::builder()
            .no_proxy()
            .build()
            .map_err(|e| AudioError::Network(e.to_string()))?;

        let params = SabrStreamParams {
            abr_url: format!("http://{addr}/videoplayback?sabr=1"),
            ustreamer_config: "AQID".to_owned(),
            po_token: Some("BAUG".to_owned()),
            itag: 251,
            last_modified: 0,
            xtags: None,
            client_name: 1,
            client_version: "2.20261001.00.00".to_owned(),
        };

        let cancel = StreamCancelToken::new(1, Arc::new(AtomicBool::new(false)));
        let mut stream = SabrAudioStream::open_with_cancel(
            TrackId::new("sabr-test"),
            params,
            Some(total_len),
            Some("audio/webm".to_owned()),
            client,
            rt.handle().clone(),
            StreamConfig::default(),
            None,
            cancel,
        )?;
        let handle = stream.buffer_handle();
        assert!(stream.is_seekable());
        assert_eq!(handle.mime_type().as_deref(), Some("audio/webm"));

        let mut all = Vec::new();
        stream.read_to_end(&mut all)?;
        assert_eq!(all, expected);
        assert_eq!(stream.byte_len(), Some(total_len));
        assert_eq!(handle.buffered_byte_ranges(), vec![(0, total_len)]);

        // Seek back to middle and end.
        let pos = stream.seek(SeekFrom::Start(100))?;
        assert_eq!(pos, 100);
        let mut slice = [0u8; 32];
        stream.read_exact(&mut slice)?;
        assert_eq!(&slice[..], &expected[100..132]);

        let tail_pos = stream.seek(SeekFrom::End(-16))?;
        assert_eq!(tail_pos, total_len - 16);
        let mut tail = [0u8; 16];
        stream.read_exact(&mut tail)?;
        assert_eq!(&tail[..], &expected[(expected.len() - 16)..]);

        stop.store(true, Ordering::Release);
        let _ = srv.join();
        Ok(())
    }

    #[test]
    fn sabr_context_update_and_sending_policy_roundtrip() {
        let mut ump = Vec::new();

        // Part 57: SabrContextUpdate (type=2, send_by_default=false, write_policy=1 OVERWRITE)
        let mut upd1 = Vec::new();
        pb_write_varint_field(&mut upd1, 1, 2);
        pb_write_varint_field(&mut upd1, 2, 1);
        pb_write_bytes_field(&mut upd1, 3, b"ctx-alpha");
        pb_write_varint_field(&mut upd1, 4, 0);
        pb_write_varint_field(&mut upd1, 5, 1);
        write_ump_part(&mut ump, UMP_PART_SABR_CONTEXT_UPDATE, &upd1);

        // Part 57: SabrContextUpdate (type=5, send_by_default=true, write_policy=1 OVERWRITE)
        let mut upd2 = Vec::new();
        pb_write_varint_field(&mut upd2, 1, 5);
        pb_write_varint_field(&mut upd2, 2, 2);
        pb_write_bytes_field(&mut upd2, 3, b"ctx-beta");
        pb_write_varint_field(&mut upd2, 4, 1);
        pb_write_varint_field(&mut upd2, 5, 1);
        write_ump_part(&mut ump, UMP_PART_SABR_CONTEXT_UPDATE, &upd2);

        // Part 57: SabrContextUpdate (type=5, write_policy=2 KEEP_EXISTING must not overwrite)
        let mut upd3 = Vec::new();
        pb_write_varint_field(&mut upd3, 1, 5);
        pb_write_varint_field(&mut upd3, 2, 2);
        pb_write_bytes_field(&mut upd3, 3, b"ignored-overwrite");
        pb_write_varint_field(&mut upd3, 4, 0);
        pb_write_varint_field(&mut upd3, 5, 2);
        write_ump_part(&mut ump, UMP_PART_SABR_CONTEXT_UPDATE, &upd3);

        // Part 59: SabrContextSendingPolicy (unpacked start_policy=[2], packed stop_policy=[9, 10], packed discard_policy=[7])
        let mut pol = Vec::new();
        pb_write_varint_field(&mut pol, 1, 2);
        let mut packed_stop = Vec::new();
        pb_write_varint(&mut packed_stop, 9);
        pb_write_varint(&mut packed_stop, 10);
        pb_write_bytes_field(&mut pol, 2, &packed_stop);
        let mut packed_discard = Vec::new();
        pb_write_varint(&mut packed_discard, 7);
        pb_write_bytes_field(&mut pol, 3, &packed_discard);
        write_ump_part(&mut ump, UMP_PART_SABR_CONTEXT_SENDING_POLICY, &pol);

        let parsed = parse_ump_response(&ump);
        assert_eq!(parsed.ump_part_ids, vec![57, 57, 57, 59]);
        assert_eq!(parsed.sabr_context_updates.len(), 3);
        assert_eq!(parsed.sabr_context_sending_policies.len(), 1);
        assert_eq!(parsed.sabr_context_sending_policies[0].start_policy, vec![2]);
        assert_eq!(
            parsed.sabr_context_sending_policies[0].stop_policy,
            vec![9, 10]
        );
        assert_eq!(
            parsed.sabr_context_sending_policies[0].discard_policy,
            vec![7]
        );

        let mut sabr_contexts: BTreeMap<i32, Vec<u8>> = BTreeMap::new();
        sabr_contexts.insert(7, b"stale".to_vec());
        let mut active: BTreeSet<i32> = BTreeSet::from([7, 9]);

        for update in parsed.sabr_context_updates {
            if !update.value.is_empty()
                && (update.write_policy != 2 || !sabr_contexts.contains_key(&update.context_type))
            {
                sabr_contexts.insert(update.context_type, update.value);
            }
            if update.send_by_default {
                active.insert(update.context_type);
            }
        }
        for policy in parsed.sabr_context_sending_policies {
            for t in policy.start_policy {
                active.insert(t);
            }
            for t in policy.stop_policy {
                active.remove(&t);
            }
            for t in policy.discard_policy {
                active.remove(&t);
                sabr_contexts.remove(&t);
            }
        }

        assert!(!sabr_contexts.contains_key(&7));
        assert_eq!(sabr_contexts.get(&2).map(Vec::as_slice), Some(&b"ctx-alpha"[..]));
        assert_eq!(sabr_contexts.get(&5).map(Vec::as_slice), Some(&b"ctx-beta"[..]));
        assert_eq!(active, BTreeSet::from([2, 5]));

        let params = SabrStreamParams {
            abr_url: "https://example.invalid/videoplayback".to_owned(),
            ustreamer_config: "AQID".to_owned(),
            po_token: None,
            itag: 251,
            last_modified: 0,
            xtags: None,
            client_name: 1,
            client_version: "2.20261001.00.00".to_owned(),
        };
        let encoded = encode_abr_request(
            &params,
            &[1, 2, 3],
            None,
            &[],
            &sabr_contexts,
            &active,
            None,
            false,
            0,
        );

        // Extract field 19 (StreamerContext) and decode repeated field 5 (SabrContext)
        let mut offset = 0usize;
        let mut streamer_ctx_bytes: Option<&[u8]> = None;
        while offset < encoded.len() {
            let Some(tag) = pb_read_varint(&encoded, &mut offset) else {
                break;
            };
            let field = (tag >> 3) as u32;
            let wire = (tag & 0x07) as u8;
            if wire == 2
                && let Some(raw) = pb_read_bytes(&encoded, &mut offset)
            {
                if field == 19 {
                    streamer_ctx_bytes = Some(raw);
                }
            } else if pb_skip_field(&encoded, &mut offset, wire).is_none() {
                break;
            }
        }

        let mut decoded_contexts: Vec<(i32, Vec<u8>)> = Vec::new();
        if let Some(ctx_bytes) = streamer_ctx_bytes {
            let mut c_off = 0usize;
            while c_off < ctx_bytes.len() {
                let Some(tag) = pb_read_varint(ctx_bytes, &mut c_off) else {
                    break;
                };
                let field = (tag >> 3) as u32;
                let wire = (tag & 0x07) as u8;
                if field == 5
                    && wire == 2
                    && let Some(raw) = pb_read_bytes(ctx_bytes, &mut c_off)
                {
                    let mut sc_off = 0usize;
                    let mut sc_type = 0i32;
                    let mut sc_val = Vec::new();
                    while sc_off < raw.len() {
                        let Some(sc_tag) = pb_read_varint(raw, &mut sc_off) else {
                            break;
                        };
                        let sc_field = (sc_tag >> 3) as u32;
                        let sc_wire = (sc_tag & 0x07) as u8;
                        match (sc_field, sc_wire) {
                            (1, 0) => {
                                if let Some(v) = pb_read_varint(raw, &mut sc_off) {
                                    sc_type = v as i32;
                                }
                            }
                            (2, 2) => {
                                if let Some(v) = pb_read_bytes(raw, &mut sc_off) {
                                    sc_val = v.to_vec();
                                }
                            }
                            _ => {
                                if pb_skip_field(raw, &mut sc_off, sc_wire).is_none() {
                                    break;
                                }
                            }
                        }
                    }
                    decoded_contexts.push((sc_type, sc_val));
                } else if pb_skip_field(ctx_bytes, &mut c_off, wire).is_none() {
                    break;
                }
            }
        }

        assert_eq!(
            decoded_contexts,
            vec![
                (2, b"ctx-alpha".to_vec()),
                (5, b"ctx-beta".to_vec()),
            ]
        );
    }

    fn extract_player_time_ms(request_body: &[u8]) -> Option<u64> {
        let mut offset = 0usize;
        while offset < request_body.len() {
            let tag = pb_read_varint(request_body, &mut offset)?;
            let field = (tag >> 3) as u32;
            let wire = (tag & 0x07) as u8;
            if field == 1 && wire == 2 {
                let state_bytes = pb_read_bytes(request_body, &mut offset)?;
                let mut s_off = 0usize;
                while s_off < state_bytes.len() {
                    let s_tag = pb_read_varint(state_bytes, &mut s_off)?;
                    let s_field = (s_tag >> 3) as u32;
                    let s_wire = (s_tag & 0x07) as u8;
                    if s_field == 28 && s_wire == 0 {
                        return pb_read_varint(state_bytes, &mut s_off);
                    }
                    pb_skip_field(state_bytes, &mut s_off, s_wire)?;
                }
                return None;
            }
            pb_skip_field(request_body, &mut offset, wire)?;
        }
        None
    }

    #[test]
    fn ebml_void_padding_has_exact_length_and_valid_vint() -> AudioResult<()> {
        assert!(build_ebml_void_padding(0).is_none());
        assert!(build_ebml_void_padding(1).is_none());
        assert!(build_ebml_void_padding(2_097_155).is_none());

        let cases: &[(u64, &[u8])] = &[
            (2, &[0xEC, 0x80]),
            (128, &[0xEC, 0xFE]),
            (129, &[0xEC, 0x40, 0x7E]),
            (371, &[0xEC, 0x41, 0x70]),
            (16_385, &[0xEC, 0x7F, 0xFE]),
            (16_386, &[0xEC, 0x20, 0x3F, 0xFE]),
        ];

        for &(size, expected_header) in cases {
            let chunk = build_ebml_void_padding(size).ok_or_else(|| {
                AudioError::Network(format!("expected EBML Void padding for size {size}"))
            })?;
            assert_eq!(chunk.len() as u64, size);
            assert_eq!(&chunk[..expected_header.len()], expected_header);
            assert!(chunk[expected_header.len()..].iter().all(|&b| b == 0));

            let lead = chunk[1];
            let (vint_len, payload_len) = if (lead & 0x80) != 0 {
                (1usize, u64::from(lead & 0x7F))
            } else if (lead & 0x40) != 0 {
                (2usize, (u64::from(lead & 0x3F) << 8) | u64::from(chunk[2]))
            } else if (lead & 0x20) != 0 {
                (
                    3usize,
                    (u64::from(lead & 0x1F) << 16)
                        | (u64::from(chunk[2]) << 8)
                        | u64::from(chunk[3]),
                )
            } else {
                return Err(AudioError::Network(format!(
                    "unexpected EBML VINT lead byte 0x{lead:02x}"
                )));
            };
            assert_eq!(1 + vint_len, expected_header.len());
            assert_eq!(1 + (vint_len as u64) + payload_len, size);
        }

        Ok(())
    }

    #[test]
    fn mp4_free_box_padding_has_exact_length() -> AudioResult<()> {
        assert!(build_mp4_free_box_padding(0).is_none());
        assert!(build_mp4_free_box_padding(7).is_none());

        for size in [8u64, 256u64] {
            let chunk = build_mp4_free_box_padding(size).ok_or_else(|| {
                AudioError::Network(format!("expected MP4 free box padding for size {size}"))
            })?;
            assert_eq!(chunk.len() as u64, size);
            assert_eq!(&chunk[0..4], &(size as u32).to_be_bytes());
            assert_eq!(&chunk[4..8], b"free");
            assert!(chunk[8..].iter().all(|&b| b == 0));
        }

        Ok(())
    }

    #[test]
    fn sabr_stream_advances_player_time_ms_and_bridges_index_gap() -> AudioResult<()> {
        let init_bytes: Vec<u8> = (0u8..64).collect();
        let seg1_start: u64 = 200;
        let gap_len = seg1_start - init_bytes.len() as u64;
        let expected_void = build_ebml_void_padding(gap_len)
            .ok_or_else(|| AudioError::Network("expected EBML Void gap chunk".to_owned()))?;
        let seg1_bytes: Vec<u8> = (64u8..192).collect();
        let seg2_bytes: Vec<u8> = (192u8..=255).collect();
        let seg2_start = seg1_start + seg1_bytes.len() as u64;
        let total_len = seg2_start + seg2_bytes.len() as u64;

        let build_ump_segment = |header_id: u32,
                                 start_range: u64,
                                 is_init: bool,
                                 seq: u64,
                                 start_ms: u64,
                                 duration_ms: u64,
                                 payload: &[u8]|
         -> Vec<u8> {
            let mut ump = Vec::new();
            let mut mh = Vec::new();
            pb_write_varint_field(&mut mh, 1, u64::from(header_id));
            pb_write_varint_field(&mut mh, 3, 251);
            pb_write_varint_field(&mut mh, 6, start_range);
            if is_init {
                pb_write_varint_field(&mut mh, 8, 1);
            }
            pb_write_varint_field(&mut mh, 9, seq);
            pb_write_varint_field(&mut mh, 11, start_ms);
            pb_write_varint_field(&mut mh, 12, duration_ms);
            pb_write_varint_field(&mut mh, 14, total_len);
            write_ump_part(&mut ump, UMP_PART_MEDIA_HEADER, &mh);

            let mut media = Vec::new();
            write_ump_varint(&mut media, header_id);
            media.extend_from_slice(payload);
            write_ump_part(&mut ump, UMP_PART_MEDIA, &media);

            let mut mend = Vec::new();
            write_ump_varint(&mut mend, header_id);
            write_ump_part(&mut ump, UMP_PART_MEDIA_END, &mend);
            ump
        };

        let resp0 = {
            let mut r = Vec::new();
            let mut fmt_id = Vec::new();
            pb_write_varint_field(&mut fmt_id, 1, 251);
            let mut fim = Vec::new();
            pb_write_bytes_field(&mut fim, 2, &fmt_id);
            pb_write_varint_field(&mut fim, 3, 10_000);
            pb_write_varint_field(&mut fim, 4, 2);
            write_ump_part(&mut r, UMP_PART_FORMAT_INIT_METADATA, &fim);
            r.extend_from_slice(&build_ump_segment(1, 0, true, 0, 0, 0, &init_bytes));
            r.extend_from_slice(&build_ump_segment(
                2,
                seg1_start,
                false,
                1,
                0,
                5_000,
                &seg1_bytes,
            ));
            r
        };
        let resp1 = {
            let mut r = build_ump_segment(3, seg2_start, false, 2, 5_000, 5_000, &seg2_bytes);
            let mut nrp = Vec::new();
            pb_write_varint_field(&mut nrp, 4, 5_000);
            write_ump_part(&mut r, UMP_PART_NEXT_REQUEST_POLICY, &nrp);
            r
        };

        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?;
        listener.set_nonblocking(true)?;
        let stop = Arc::new(AtomicBool::new(false));
        let stop_srv = Arc::clone(&stop);
        let req_count = Arc::new(AtomicUsize::new(0));
        let req_count_srv = Arc::clone(&req_count);
        let captured_bodies: Arc<Mutex<Vec<Vec<u8>>>> = Arc::new(Mutex::new(Vec::new()));
        let captured_srv = Arc::clone(&captured_bodies);

        let srv = thread::spawn(move || {
            while !stop_srv.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((mut conn, _)) => {
                        let _ = conn.set_nonblocking(false);
                        let _ = conn.set_read_timeout(Some(Duration::from_secs(2)));
                        let mut req_buf = Vec::new();
                        let mut tmp = [0u8; 1024];
                        let mut header_end = None;
                        while header_end.is_none() {
                            match conn.read(&mut tmp) {
                                Ok(0) | Err(_) => break,
                                Ok(n) => {
                                    req_buf.extend_from_slice(&tmp[..n]);
                                    if let Some(pos) =
                                        req_buf.windows(4).position(|w| w == b"\r\n\r\n")
                                    {
                                        header_end = Some(pos + 4);
                                    }
                                }
                            }
                        }
                        if let Some(h_end) = header_end {
                            let hdr_text = String::from_utf8_lossy(&req_buf[..h_end]);
                            let content_len = hdr_text
                                .lines()
                                .find_map(|line| {
                                    let (k, v) = line.split_once(':')?;
                                    if k.trim().eq_ignore_ascii_case("content-length") {
                                        v.trim().parse::<usize>().ok()
                                    } else {
                                        None
                                    }
                                })
                                .unwrap_or(0);
                            while req_buf.len().saturating_sub(h_end) < content_len {
                                match conn.read(&mut tmp) {
                                    Ok(0) | Err(_) => break,
                                    Ok(n) => req_buf.extend_from_slice(&tmp[..n]),
                                }
                            }
                            let body_end = h_end.saturating_add(content_len).min(req_buf.len());
                            captured_srv
                                .lock()
                                .unwrap_or_else(PoisonError::into_inner)
                                .push(req_buf[h_end..body_end].to_vec());
                        }

                        let idx = req_count_srv.fetch_add(1, Ordering::AcqRel);
                        let body = match idx {
                            0 => &resp0[..],
                            1 => &resp1[..],
                            _ => &[][..],
                        };
                        let header = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/vnd.yt-ump\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = conn.write_all(header.as_bytes());
                        let _ = conn.write_all(body);
                    }
                    Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .map_err(AudioError::Io)?;
        let client = Client::builder()
            .no_proxy()
            .build()
            .map_err(|e| AudioError::Network(e.to_string()))?;

        let params = SabrStreamParams {
            abr_url: format!("http://{addr}/videoplayback?sabr=1"),
            ustreamer_config: "AQID".to_owned(),
            po_token: Some("BAUG".to_owned()),
            itag: 251,
            last_modified: 0,
            xtags: None,
            client_name: 1,
            client_version: "2.20261001.00.00".to_owned(),
        };

        let cancel = StreamCancelToken::new(1, Arc::new(AtomicBool::new(false)));
        let mut stream = SabrAudioStream::open_with_cancel(
            TrackId::new("sabr-gap-test"),
            params,
            Some(total_len),
            Some("audio/webm; codecs=\"opus\"".to_owned()),
            client,
            rt.handle().clone(),
            StreamConfig::default(),
            None,
            cancel,
        )?;
        let handle = stream.buffer_handle();

        let mut all = Vec::new();
        stream.read_to_end(&mut all)?;
        assert_eq!(all.len() as u64, total_len);
        assert_eq!(&all[..init_bytes.len()], &init_bytes[..]);
        assert_eq!(&all[init_bytes.len()..seg1_start as usize], &expected_void[..]);
        assert_eq!(
            &all[seg1_start as usize..seg2_start as usize],
            &seg1_bytes[..]
        );
        assert_eq!(&all[seg2_start as usize..], &seg2_bytes[..]);
        assert_eq!(handle.buffered_byte_ranges(), vec![(0, total_len)]);

        stop.store(true, Ordering::Release);
        let _ = srv.join();

        let bodies = captured_bodies
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        assert_eq!(bodies.len(), 2);
        assert_eq!(extract_player_time_ms(&bodies[0]), Some(0));
        assert_eq!(extract_player_time_ms(&bodies[1]), Some(5_000));

        Ok(())
    }

    #[test]
    fn sabr_redirect_commits_media_and_redirects_next_request() -> AudioResult<()> {
        let init_bytes: Vec<u8> = (0u8..64).collect();
        let seg1_bytes: Vec<u8> = (64u8..192).collect();
        let seg2_bytes: Vec<u8> = (192u8..=255).collect();
        let mut expected = Vec::new();
        expected.extend_from_slice(&init_bytes);
        expected.extend_from_slice(&seg1_bytes);
        expected.extend_from_slice(&seg2_bytes);
        let total_len = expected.len() as u64;

        let build_ump_segment = |header_id: u32,
                                 start_range: u64,
                                 is_init: bool,
                                 seq: u64,
                                 start_ms: u64,
                                 duration_ms: u64,
                                 payload: &[u8]|
         -> Vec<u8> {
            let mut ump = Vec::new();
            let mut mh = Vec::new();
            pb_write_varint_field(&mut mh, 1, u64::from(header_id));
            pb_write_varint_field(&mut mh, 3, 251);
            pb_write_varint_field(&mut mh, 6, start_range);
            if is_init {
                pb_write_varint_field(&mut mh, 8, 1);
            }
            pb_write_varint_field(&mut mh, 9, seq);
            pb_write_varint_field(&mut mh, 11, start_ms);
            pb_write_varint_field(&mut mh, 12, duration_ms);
            pb_write_varint_field(&mut mh, 14, total_len);
            write_ump_part(&mut ump, UMP_PART_MEDIA_HEADER, &mh);

            let mut media = Vec::new();
            write_ump_varint(&mut media, header_id);
            media.extend_from_slice(payload);
            write_ump_part(&mut ump, UMP_PART_MEDIA, &media);

            let mut mend = Vec::new();
            write_ump_varint(&mut mend, header_id);
            write_ump_part(&mut ump, UMP_PART_MEDIA_END, &mend);
            ump
        };

        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?;
        listener.set_nonblocking(true)?;
        let redirect_url = format!("http://{addr}/redirected?sabr=1");

        // Response 0 carries Part 42 (FORMAT_INITIALIZATION_METADATA), Part 43 (SABR_REDIRECT),
        // and valid media segments (init + seq 1) in the same UMP payload.
        let resp0 = {
            let mut r = Vec::new();
            let mut fmt_id = Vec::new();
            pb_write_varint_field(&mut fmt_id, 1, 251);
            let mut fim = Vec::new();
            pb_write_bytes_field(&mut fim, 2, &fmt_id);
            pb_write_varint_field(&mut fim, 3, 10_000);
            pb_write_varint_field(&mut fim, 4, 2);
            write_ump_part(&mut r, UMP_PART_FORMAT_INIT_METADATA, &fim);

            let mut redir = Vec::new();
            pb_write_bytes_field(&mut redir, 1, redirect_url.as_bytes());
            write_ump_part(&mut r, UMP_PART_SABR_REDIRECT, &redir);

            r.extend_from_slice(&build_ump_segment(1, 0, true, 0, 0, 0, &init_bytes));
            r.extend_from_slice(&build_ump_segment(
                2,
                init_bytes.len() as u64,
                false,
                1,
                0,
                5_000,
                &seg1_bytes,
            ));
            r
        };
        let resp1 = build_ump_segment(
            3,
            (init_bytes.len() + seg1_bytes.len()) as u64,
            false,
            2,
            5_000,
            5_000,
            &seg2_bytes,
        );

        let stop = Arc::new(AtomicBool::new(false));
        let stop_srv = Arc::clone(&stop);
        let req_count = Arc::new(AtomicUsize::new(0));
        let req_count_srv = Arc::clone(&req_count);
        let captured_paths: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let paths_srv = Arc::clone(&captured_paths);

        let srv = thread::spawn(move || {
            while !stop_srv.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((mut conn, _)) => {
                        let _ = conn.set_nonblocking(false);
                        let _ = conn.set_read_timeout(Some(Duration::from_secs(2)));
                        let mut req_buf = Vec::new();
                        let mut tmp = [0u8; 1024];
                        let mut header_end = None;
                        while header_end.is_none() {
                            match conn.read(&mut tmp) {
                                Ok(0) | Err(_) => break,
                                Ok(n) => {
                                    req_buf.extend_from_slice(&tmp[..n]);
                                    if let Some(pos) =
                                        req_buf.windows(4).position(|w| w == b"\r\n\r\n")
                                    {
                                        header_end = Some(pos + 4);
                                    }
                                }
                            }
                        }
                        if let Some(h_end) = header_end {
                            let hdr_text = String::from_utf8_lossy(&req_buf[..h_end]);
                            if let Some(req_line) = hdr_text.lines().next()
                                && let Some(path) = req_line.split_whitespace().nth(1)
                            {
                                paths_srv
                                    .lock()
                                    .unwrap_or_else(PoisonError::into_inner)
                                    .push(path.to_owned());
                            }
                            let content_len = hdr_text
                                .lines()
                                .find_map(|line| {
                                    let (k, v) = line.split_once(':')?;
                                    if k.trim().eq_ignore_ascii_case("content-length") {
                                        v.trim().parse::<usize>().ok()
                                    } else {
                                        None
                                    }
                                })
                                .unwrap_or(0);
                            while req_buf.len().saturating_sub(h_end) < content_len {
                                match conn.read(&mut tmp) {
                                    Ok(0) | Err(_) => break,
                                    Ok(n) => req_buf.extend_from_slice(&tmp[..n]),
                                }
                            }
                        }

                        let idx = req_count_srv.fetch_add(1, Ordering::AcqRel);
                        let body = match idx {
                            0 => &resp0[..],
                            1 => &resp1[..],
                            _ => &[][..],
                        };
                        let header = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/vnd.yt-ump\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = conn.write_all(header.as_bytes());
                        let _ = conn.write_all(body);
                        let _ = conn.flush();
                        let _ = conn.shutdown(std::net::Shutdown::Write);
                    }
                    Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .map_err(AudioError::Io)?;
        let client = Client::builder()
            .no_proxy()
            .build()
            .map_err(|e| AudioError::Network(e.to_string()))?;

        let params = SabrStreamParams {
            abr_url: format!("http://{addr}/initial?sabr=1"),
            ustreamer_config: "AQID".to_owned(),
            po_token: Some("BAUG".to_owned()),
            itag: 251,
            last_modified: 0,
            xtags: None,
            client_name: 1,
            client_version: "2.20261001.00.00".to_owned(),
        };

        let cancel = StreamCancelToken::new(1, Arc::new(AtomicBool::new(false)));
        let mut stream = SabrAudioStream::open_with_cancel(
            TrackId::new("sabr-redirect-media-test"),
            params,
            Some(total_len),
            Some("audio/webm".to_owned()),
            client,
            rt.handle().clone(),
            StreamConfig::default(),
            None,
            cancel,
        )?;

        let mut all = Vec::new();
        stream.read_to_end(&mut all)?;
        assert_eq!(all, expected);

        stop.store(true, Ordering::Release);
        let _ = srv.join();

        let paths = captured_paths
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        assert_eq!(paths.len(), 2);
        assert!(paths[0].starts_with("/initial?sabr=1"));
        assert!(paths[1].starts_with("/redirected?sabr=1"));

        Ok(())
    }

    #[test]
    fn sabr_read_returns_cancelled_error_when_cancelled_during_wait() -> AudioResult<()> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?;
        listener.set_nonblocking(true)?;

        let stop = Arc::new(AtomicBool::new(false));
        let stop_srv = Arc::clone(&stop);
        let srv = thread::spawn(move || {
            let mut held = Vec::new();
            while !stop_srv.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((conn, _)) => held.push(conn),
                    Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .map_err(AudioError::Io)?;
        let client = Client::builder()
            .no_proxy()
            .build()
            .map_err(|e| AudioError::Network(e.to_string()))?;

        let params = SabrStreamParams {
            abr_url: format!("http://{addr}/videoplayback?sabr=1"),
            ustreamer_config: "AQID".to_owned(),
            po_token: Some("BAUG".to_owned()),
            itag: 251,
            last_modified: 0,
            xtags: None,
            client_name: 1,
            client_version: "2.20261001.00.00".to_owned(),
        };

        let flag = Arc::new(AtomicBool::new(false));
        let cancel = StreamCancelToken::new(1, Arc::clone(&flag));
        let mut stream = SabrAudioStream::open_with_cancel(
            TrackId::new("sabr-cancel-read-test"),
            params,
            Some(1024),
            Some("audio/webm".to_owned()),
            client,
            rt.handle().clone(),
            StreamConfig::default(),
            None,
            cancel.clone(),
        )?;

        let canceller = thread::spawn(move || {
            thread::sleep(Duration::from_millis(30));
            cancel.cancel();
        });

        let mut buf = [0u8; 64];
        let err = match stream.read(&mut buf) {
            Ok(n) => {
                stop.store(true, Ordering::Release);
                let _ = canceller.join();
                let _ = srv.join();
                return Err(AudioError::Decode(format!(
                    "expected Cancelled error from SabrAudioStream::read, got Ok({n})"
                )));
            }
            Err(err) => err,
        };

        stop.store(true, Ordering::Release);
        let _ = canceller.join();
        let _ = srv.join();

        let downcast = err
            .into_inner()
            .and_then(|inner| inner.downcast::<AudioError>().ok());
        assert!(matches!(downcast.as_deref(), Some(AudioError::Cancelled)));
        Ok(())
    }

    #[test]
    fn sabr_stream_rotates_session_when_server_caps_initial_session() -> AudioResult<()> {
        use crate::stream::{ResolveUrlFuture, ResolvedStreamUrl};

        struct MockSabrResolver {
            resolved: ResolvedStreamUrl,
            calls: Arc<AtomicUsize>,
        }

        impl StreamUrlResolver for MockSabrResolver {
            fn resolve_stream_url<'a>(&'a self, _track_id: &'a TrackId) -> ResolveUrlFuture<'a> {
                self.calls.fetch_add(1, Ordering::AcqRel);
                let resolved = self.resolved.clone();
                Box::pin(async move { Ok(resolved) })
            }
        }

        let init_bytes: Vec<u8> = (0u8..64).collect();
        let seg1_bytes: Vec<u8> = (64u8..128).collect();
        let seg2_bytes: Vec<u8> = (128u8..192).collect();
        let seg3_bytes: Vec<u8> = (192u8..224).collect();
        let seg4_bytes: Vec<u8> = (224u8..=255).collect();

        let mut expected = Vec::new();
        expected.extend_from_slice(&init_bytes);
        expected.extend_from_slice(&seg1_bytes);
        expected.extend_from_slice(&seg2_bytes);
        expected.extend_from_slice(&seg3_bytes);
        expected.extend_from_slice(&seg4_bytes);
        let total_len = expected.len() as u64;

        let build_ump_segment = |header_id: u32,
                                 start_range: u64,
                                 is_init: bool,
                                 seq: u64,
                                 start_ms: u64,
                                 duration_ms: u64,
                                 payload: &[u8]|
         -> Vec<u8> {
            let mut ump = Vec::new();
            let mut mh = Vec::new();
            pb_write_varint_field(&mut mh, 1, u64::from(header_id));
            pb_write_varint_field(&mut mh, 3, 251);
            pb_write_varint_field(&mut mh, 6, start_range);
            if is_init {
                pb_write_varint_field(&mut mh, 8, 1);
            }
            pb_write_varint_field(&mut mh, 9, seq);
            pb_write_varint_field(&mut mh, 11, start_ms);
            pb_write_varint_field(&mut mh, 12, duration_ms);
            pb_write_varint_field(&mut mh, 14, total_len);
            write_ump_part(&mut ump, UMP_PART_MEDIA_HEADER, &mh);

            let mut media = Vec::new();
            write_ump_varint(&mut media, header_id);
            media.extend_from_slice(payload);
            write_ump_part(&mut ump, UMP_PART_MEDIA, &media);

            let mut mend = Vec::new();
            write_ump_varint(&mut mend, header_id);
            write_ump_part(&mut ump, UMP_PART_MEDIA_END, &mend);
            ump
        };

        let sabr1_resp0 = {
            let mut r = Vec::new();
            let mut fmt_id = Vec::new();
            pb_write_varint_field(&mut fmt_id, 1, 251);
            let mut fim = Vec::new();
            pb_write_bytes_field(&mut fim, 2, &fmt_id);
            pb_write_varint_field(&mut fim, 3, 40_000);
            pb_write_varint_field(&mut fim, 4, 4);
            write_ump_part(&mut r, UMP_PART_FORMAT_INIT_METADATA, &fim);

            r.extend_from_slice(&build_ump_segment(1, 0, true, 0, 0, 0, &init_bytes));
            r.extend_from_slice(&build_ump_segment(
                2,
                init_bytes.len() as u64,
                false,
                1,
                0,
                10_000,
                &seg1_bytes,
            ));
            r.extend_from_slice(&build_ump_segment(
                3,
                (init_bytes.len() + seg1_bytes.len()) as u64,
                false,
                2,
                10_000,
                10_000,
                &seg2_bytes,
            ));
            r
        };

        let sabr2_resp0 = {
            let mut r = Vec::new();
            r.extend_from_slice(&build_ump_segment(
                4,
                (init_bytes.len() + seg1_bytes.len() + seg2_bytes.len()) as u64,
                false,
                3,
                20_000,
                10_000,
                &seg3_bytes,
            ));
            r.extend_from_slice(&build_ump_segment(
                5,
                (init_bytes.len() + seg1_bytes.len() + seg2_bytes.len() + seg3_bytes.len()) as u64,
                false,
                4,
                30_000,
                10_000,
                &seg4_bytes,
            ));
            r
        };

        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?;
        listener.set_nonblocking(true)?;

        let stop = Arc::new(AtomicBool::new(false));
        let stop_srv = Arc::clone(&stop);
        let sabr1_reqs = Arc::new(AtomicUsize::new(0));
        let sabr1_reqs_srv = Arc::clone(&sabr1_reqs);
        let sabr2_reqs = Arc::new(AtomicUsize::new(0));
        let sabr2_reqs_srv = Arc::clone(&sabr2_reqs);
        let sabr2_bodies: Arc<Mutex<Vec<Vec<u8>>>> = Arc::new(Mutex::new(Vec::new()));
        let sabr2_bodies_srv = Arc::clone(&sabr2_bodies);

        let srv = thread::spawn(move || {
            while !stop_srv.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((mut conn, _)) => {
                        let _ = conn.set_nonblocking(false);
                        let _ = conn.set_read_timeout(Some(Duration::from_secs(2)));
                        let mut req_buf = Vec::new();
                        let mut tmp = [0u8; 1024];
                        let mut header_end = None;
                        while header_end.is_none() {
                            match conn.read(&mut tmp) {
                                Ok(0) | Err(_) => break,
                                Ok(n) => {
                                    req_buf.extend_from_slice(&tmp[..n]);
                                    if let Some(pos) =
                                        req_buf.windows(4).position(|w| w == b"\r\n\r\n")
                                    {
                                        header_end = Some(pos + 4);
                                    }
                                }
                            }
                        }

                        let mut path = String::new();
                        let mut req_body = Vec::new();
                        if let Some(h_end) = header_end {
                            let hdr_text = String::from_utf8_lossy(&req_buf[..h_end]);
                            if let Some(req_line) = hdr_text.lines().next()
                                && let Some(p) = req_line.split_whitespace().nth(1)
                            {
                                path = p.to_owned();
                            }
                            let content_len = hdr_text
                                .lines()
                                .find_map(|line| {
                                    let (k, v) = line.split_once(':')?;
                                    if k.trim().eq_ignore_ascii_case("content-length") {
                                        v.trim().parse::<usize>().ok()
                                    } else {
                                        None
                                    }
                                })
                                .unwrap_or(0);
                            while req_buf.len().saturating_sub(h_end) < content_len {
                                match conn.read(&mut tmp) {
                                    Ok(0) | Err(_) => break,
                                    Ok(n) => req_buf.extend_from_slice(&tmp[..n]),
                                }
                            }
                            let body_end = h_end.saturating_add(content_len).min(req_buf.len());
                            req_body = req_buf[h_end..body_end].to_vec();
                        }

                        let body: &[u8] = if path.starts_with("/sabr1") {
                            let idx = sabr1_reqs_srv.fetch_add(1, Ordering::AcqRel);
                            if idx == 0 {
                                &sabr1_resp0[..]
                            } else {
                                &[][..]
                            }
                        } else if path.starts_with("/sabr2") {
                            sabr2_bodies_srv
                                .lock()
                                .unwrap_or_else(PoisonError::into_inner)
                                .push(req_body);
                            let idx = sabr2_reqs_srv.fetch_add(1, Ordering::AcqRel);
                            if idx == 0 {
                                &sabr2_resp0[..]
                            } else {
                                &[][..]
                            }
                        } else {
                            &[][..]
                        };

                        let header = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/vnd.yt-ump\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = conn.write_all(header.as_bytes());
                        let _ = conn.write_all(body);
                        let _ = conn.flush();
                        let _ = conn.shutdown(std::net::Shutdown::Write);
                    }
                    Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .map_err(AudioError::Io)?;
        let client = Client::builder()
            .no_proxy()
            .build()
            .map_err(|e| AudioError::Network(e.to_string()))?;

        let initial_params = SabrStreamParams {
            abr_url: format!("http://{addr}/sabr1?sabr=1"),
            ustreamer_config: "AQID".to_owned(),
            po_token: Some("BAUG".to_owned()),
            itag: 251,
            last_modified: 1_700_000_000,
            xtags: None,
            client_name: 1,
            client_version: "2.20261001.00.00".to_owned(),
        };

        let rotated_params = SabrStreamParams {
            abr_url: format!("http://{addr}/sabr2?sabr=1"),
            ustreamer_config: "BwgJ".to_owned(),
            po_token: Some("CgsM".to_owned()),
            itag: 251,
            last_modified: 1_700_000_000,
            xtags: None,
            client_name: 1,
            client_version: "2.20261001.00.01".to_owned(),
        };

        let resolver_calls = Arc::new(AtomicUsize::new(0));
        let resolver: Arc<dyn StreamUrlResolver> = Arc::new(MockSabrResolver {
            resolved: ResolvedStreamUrl::new_sabr(
                rotated_params,
                Some(total_len),
                Some("audio/webm".to_owned()),
            ),
            calls: Arc::clone(&resolver_calls),
        });

        let cancel = StreamCancelToken::new(1, Arc::new(AtomicBool::new(false)));
        let mut stream = SabrAudioStream::open_with_cancel(
            TrackId::new("sabr-rotation-test"),
            initial_params,
            Some(total_len),
            Some("audio/webm".to_owned()),
            client,
            rt.handle().clone(),
            StreamConfig::default(),
            Some(resolver),
            cancel,
        )?;

        let mut all = Vec::new();
        stream.read_to_end(&mut all)?;
        assert_eq!(all, expected);

        stop.store(true, Ordering::Release);
        let _ = srv.join();

        assert_eq!(resolver_calls.load(Ordering::Acquire), 1);
        assert_eq!(sabr1_reqs.load(Ordering::Acquire), 3);
        assert_eq!(sabr2_reqs.load(Ordering::Acquire), 1);
        let bodies = sabr2_bodies.lock().unwrap_or_else(PoisonError::into_inner);
        assert_eq!(bodies.len(), 1);
        assert_eq!(extract_player_time_ms(&bodies[0]), Some(20_000));

        Ok(())
    }

    #[test]
    fn pb_read_varint_rejects_overlong_and_malformed_tenth_byte() {
        // Valid 10-byte varint for u64::MAX (9 bytes of 0xFF + 0x01).
        let valid_max = [0xFFu8, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x01];
        let mut offset = 0usize;
        assert_eq!(pb_read_varint(&valid_max, &mut offset), Some(u64::MAX));
        assert_eq!(offset, 10);

        // 10th byte has continuation bit set (11-byte varint): must return None.
        let overlong = [0x80u8, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x81, 0x00];
        let mut offset = 0usize;
        assert_eq!(pb_read_varint(&overlong, &mut offset), None);

        // 10th byte overflows 64-bit value (0x02 > 1): must return None.
        let overflow_tenth = [0x80u8, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x02];
        let mut offset = 0usize;
        assert_eq!(pb_read_varint(&overflow_tenth, &mut offset), None);
    }

    #[test]
    fn decode_functions_stop_cleanly_on_truncated_length_delimited_fields() {
        // NextRequestPolicy: field 7 (wire 2, tag 0x3A) declares length 10,
        // but only 2 bytes follow that look like field 4 (wire 0, tag 0x20, value 99).
        // Decoder must break cleanly without re-parsing payload bytes as field 4.
        let truncated_policy = [0x3Au8, 10, 0x20, 99];
        let policy = decode_next_request_policy(&truncated_policy);
        assert_eq!(policy.playback_cookie, None);
        assert_eq!(policy.backoff_time_ms, 0);

        // SabrError: field 1 (wire 2, tag 0x0A) declares length 10,
        // followed by bytes that look like field 2 (wire 0, tag 0x10, value 42).
        let truncated_err = [0x0Au8, 10, 0x10, 42];
        let err = decode_sabr_error(&truncated_err);
        assert!(err.error_type.is_empty());
        assert_eq!(err.code, 0);

        // SabrContextUpdate: field 3 (wire 2, tag 0x1A) declares length 8,
        // followed by bytes that look like field 4 (wire 0, tag 0x20, value 1).
        let truncated_ctx = [0x1Au8, 8, 0x20, 1];
        let ctx = decode_sabr_context_update(&truncated_ctx);
        assert!(ctx.value.is_empty());
        assert!(!ctx.send_by_default);

        // MediaHeader: field 15 (wire 2, tag 0x7A) declares length 10,
        // followed by bytes that look like field 3 (wire 0, tag 0x18, value 140).
        let truncated_hdr = [0x7Au8, 10, 0x18, 140];
        let hdr = decode_media_header(&truncated_hdr);
        assert_eq!(hdr.time_range, None);
        assert_eq!(hdr.itag, 0);
    }

    #[test]
    fn sabr_stream_is_seekable_reflects_known_length_and_handles_end_seek() -> AudioResult<()> {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(AudioError::Io)?;
        let client = Client::builder()
            .no_proxy()
            .build()
            .map_err(|e| AudioError::Network(e.to_string()))?;

        // Unknown length: not seekable, SeekFrom::End returns Unsupported.
        let cancel = StreamCancelToken::new(1, Arc::new(AtomicBool::new(false)));
        let params = SabrStreamParams {
            abr_url: "http://127.0.0.1:1/videoplayback?sabr=1".to_owned(),
            ustreamer_config: "AQID".to_owned(),
            po_token: None,
            itag: 251,
            last_modified: 0,
            xtags: None,
            client_name: 1,
            client_version: "2.20261001.00.00".to_owned(),
        };
        let mut stream = SabrAudioStream::open_with_cancel(
            TrackId::new("sabr-unknown-len"),
            params,
            None,
            Some("audio/webm".to_owned()),
            client,
            rt.handle().clone(),
            StreamConfig::default(),
            None,
            cancel.clone(),
        )?;
        assert!(!stream.is_seekable());
        let end_err = stream.seek(SeekFrom::End(-4));
        assert!(
            matches!(end_err, Err(ref e) if e.kind() == io::ErrorKind::Unsupported),
            "expected Unsupported for SeekFrom::End when length is unknown"
        );
        cancel.cancel();
        let cancelled_err = stream.seek(SeekFrom::Start(0));
        assert!(cancelled_err.is_err(), "seek on cancelled stream must fail");
        Ok(())
    }

    #[test]
    fn sabr_stream_seek_forward_outside_cache_and_backward_within_cache() -> AudioResult<()> {
        let part1: Vec<u8> = (0u8..128).collect();
        let part2: Vec<u8> = (128u8..=255).collect();
        let mut expected = Vec::with_capacity(256);
        expected.extend_from_slice(&part1);
        expected.extend_from_slice(&part2);
        let total_len = expected.len() as u64;

        let build_ump = |header_id: u32,
                         start_range: u64,
                         is_init: bool,
                         seq: u64,
                         payload: &[u8],
                         include_fim_and_backoff: bool| {
            let mut ump = Vec::new();
            if include_fim_and_backoff {
                let mut fmt_id = Vec::new();
                pb_write_varint_field(&mut fmt_id, 1, 251);
                let mut fim = Vec::new();
                pb_write_bytes_field(&mut fim, 2, &fmt_id);
                pb_write_varint_field(&mut fim, 3, 10_000); // end_time_ms = 10_000
                pb_write_varint_field(&mut fim, 4, 1);
                write_ump_part(&mut ump, UMP_PART_FORMAT_INIT_METADATA, &fim);

                let mut policy = Vec::new();
                pb_write_varint_field(&mut policy, 4, 2_000); // 2s backoff, woken early by seek
                write_ump_part(&mut ump, UMP_PART_NEXT_REQUEST_POLICY, &policy);
            }
            let mut mh = Vec::new();
            pb_write_varint_field(&mut mh, 1, u64::from(header_id));
            pb_write_varint_field(&mut mh, 3, 251);
            pb_write_varint_field(&mut mh, 6, start_range);
            if is_init {
                pb_write_varint_field(&mut mh, 8, 1);
            }
            pb_write_varint_field(&mut mh, 9, seq);
            pb_write_varint_field(&mut mh, 12, 5_000);
            pb_write_varint_field(&mut mh, 14, total_len);
            write_ump_part(&mut ump, UMP_PART_MEDIA_HEADER, &mh);

            let mut media = Vec::new();
            write_ump_varint(&mut media, header_id);
            media.extend_from_slice(payload);
            write_ump_part(&mut ump, UMP_PART_MEDIA, &media);

            let mut mend = Vec::new();
            write_ump_varint(&mut mend, header_id);
            write_ump_part(&mut ump, UMP_PART_MEDIA_END, &mend);
            ump
        };
        let ump1 = build_ump(1, 0, true, 0, &part1, true);
        let ump2 = build_ump(2, 128, false, 1, &part2, false);

        let listener = TcpListener::bind("127.0.0.1:0").map_err(AudioError::Io)?;
        let addr = listener.local_addr().map_err(AudioError::Io)?;
        listener.set_nonblocking(true).map_err(AudioError::Io)?;
        let stop = Arc::new(AtomicBool::new(false));
        let stop_srv = Arc::clone(&stop);

        let srv = std::thread::spawn(move || {
            let mut req_idx = 0usize;
            while !stop_srv.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((mut sock, _)) => {
                        let _ = sock.set_nonblocking(false);
                        let _ = sock.set_read_timeout(Some(Duration::from_secs(2)));
                        let mut req_buf = Vec::new();
                        let mut tmp = [0u8; 1024];
                        let mut header_end = None;
                        while header_end.is_none() {
                            match sock.read(&mut tmp) {
                                Ok(0) | Err(_) => break,
                                Ok(n) => {
                                    req_buf.extend_from_slice(&tmp[..n]);
                                    if let Some(pos) =
                                        req_buf.windows(4).position(|w| w == b"\r\n\r\n")
                                    {
                                        header_end = Some(pos + 4);
                                    }
                                }
                            }
                        }
                        if let Some(h_end) = header_end {
                            let hdr_text = String::from_utf8_lossy(&req_buf[..h_end]);
                            let content_len = hdr_text
                                .lines()
                                .find_map(|line| {
                                    let (k, v) = line.split_once(':')?;
                                    if k.trim().eq_ignore_ascii_case("content-length") {
                                        v.trim().parse::<usize>().ok()
                                    } else {
                                        None
                                    }
                                })
                                .unwrap_or(0);
                            while req_buf.len().saturating_sub(h_end) < content_len {
                                match sock.read(&mut tmp) {
                                    Ok(0) | Err(_) => break,
                                    Ok(n) => req_buf.extend_from_slice(&tmp[..n]),
                                }
                            }
                        }
                        let body = if req_idx == 0 { &ump1 } else { &ump2 };
                        req_idx += 1;
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/vnd.yt-ump\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = sock.write_all(resp.as_bytes());
                        let _ = sock.write_all(body);
                    }
                    Err(ref e) if e.kind() == io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .map_err(AudioError::Io)?;
        let client = Client::builder()
            .no_proxy()
            .build()
            .map_err(|e| AudioError::Network(e.to_string()))?;

        let params = SabrStreamParams {
            abr_url: format!("http://{addr}/videoplayback?sabr=1"),
            ustreamer_config: "AQID".to_owned(),
            po_token: None,
            itag: 251,
            last_modified: 0,
            xtags: None,
            client_name: 1,
            client_version: "2.20261001.00.00".to_owned(),
        };
        let cancel = StreamCancelToken::new(1, Arc::new(AtomicBool::new(false)));
        let mut stream = SabrAudioStream::open_with_cancel(
            TrackId::new("sabr-seek-test"),
            params,
            Some(total_len),
            Some("audio/webm".to_owned()),
            client,
            rt.handle().clone(),
            StreamConfig::default(),
            None,
            cancel,
        )?;
        assert!(stream.is_seekable());

        // Seek forward into uncached second chunk and read once it arrives.
        let pos = stream.seek(SeekFrom::Start(200))?;
        assert_eq!(pos, 200);
        let mut ahead = [0u8; 16];
        stream.read_exact(&mut ahead)?;
        assert_eq!(&ahead[..], &expected[200..216]);

        // Seek backward into cached first chunk.
        let back = stream.seek(SeekFrom::Start(16))?;
        assert_eq!(back, 16);
        let mut earlier = [0u8; 16];
        stream.read_exact(&mut earlier)?;
        assert_eq!(&earlier[..], &expected[16..32]);

        stop.store(true, Ordering::Release);
        let _ = srv.join();
        Ok(())
    }

    #[test]
    fn sabr_stream_cancel_unblocks_waiting_seek_read() -> AudioResult<()> {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").map_err(AudioError::Io)?;
        let addr = listener.local_addr().map_err(AudioError::Io)?;
        let stop = Arc::new(AtomicBool::new(false));
        let stop_srv = Arc::clone(&stop);
        let srv = std::thread::spawn(move || {
            let _ = listener.set_nonblocking(true);
            while !stop_srv.load(std::sync::atomic::Ordering::Acquire) {
                if let Ok((sock, _)) = listener.accept() {
                    // Hold connection open without responding until stopped.
                    while !stop_srv.load(std::sync::atomic::Ordering::Acquire) {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    drop(sock);
                } else {
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
        });

        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .map_err(AudioError::Io)?;
        let client = Client::builder()
            .no_proxy()
            .build()
            .map_err(|e| AudioError::Network(e.to_string()))?;

        let params = SabrStreamParams {
            abr_url: format!("http://{addr}/videoplayback?sabr=1"),
            ustreamer_config: "AQID".to_owned(),
            po_token: None,
            itag: 251,
            last_modified: 0,
            xtags: None,
            client_name: 1,
            client_version: "2.20261001.00.00".to_owned(),
        };
        let cancel = StreamCancelToken::new(1, Arc::new(AtomicBool::new(false)));
        let mut stream = SabrAudioStream::open_with_cancel(
            TrackId::new("sabr-seek-cancel"),
            params,
            Some(1024),
            Some("audio/webm".to_owned()),
            client,
            rt.handle().clone(),
            StreamConfig::default(),
            None,
            cancel.clone(),
        )?;

        let pos = stream.seek(SeekFrom::Start(512))?;
        assert_eq!(pos, 512);

        let cancel_trigger = cancel.clone();
        let canceller = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(40));
            cancel_trigger.cancel();
        });

        let mut buf = [0u8; 16];
        let err = stream.read(&mut buf);
        assert!(err.is_err(), "cancelled read after seek must return error");
        let _ = canceller.join();
        stop.store(true, std::sync::atomic::Ordering::Release);
        let _ = srv.join();
        Ok(())
    }
}
