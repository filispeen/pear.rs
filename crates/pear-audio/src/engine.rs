use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use flume::{Receiver, RecvTimeoutError, Sender};
use pear_core::{AppEvent, BufferedRange, EventBus, PlaybackStatus, ToastLevel, TrackId};
use reqwest::Client;
use symphonia::core::io::MediaSource;
use tokio::runtime::Handle;
use tracing::{debug, info, warn};

use crate::decoder::{DecodeHint, SymphoniaDecoder};
use crate::dsp::{CrossfadeConfig, DspCommand, DspPipeline, SpectrumAnalyzer};
use crate::error::{AudioError, AudioResult};
use crate::output::{AudioSink, CpalAudioOutput, OutputFormat};
use crate::sabr::SabrAudioStream;
use crate::stream::{
    HttpRangeStream, ResolvedStreamUrl, StreamBufferHandle, StreamCancelToken, StreamConfig,
    StreamUrlResolver,
};

/// Lead time before the crossfade window to notify the controller to prepare the next track.
const CROSSFADE_PREPARE_LEAD_MS: u64 = 4_000;
/// Lead time before EOF to notify the controller to prepare the next track for gapless playback.
const GAPLESS_PREPARE_LEAD_MS: u64 = 4_000;

/// Startup configuration for [`AudioEngine`].
#[derive(Debug, Clone)]
pub struct AudioEngineConfig {
    /// CPAL ring buffer size in milliseconds (default 250 ms).
    pub output_buffer_ms: u32,
    /// Preferred audio output device ID (`None` uses the system default).
    pub output_device_id: Option<String>,
    /// Number of logarithmic spectrum bands for [`SpectrumAnalyzer`].
    pub spectrum_bars: usize,
    /// Interval for publishing `AppEvent::PlaybackPositionTick` to `EventBus`.
    pub tick_interval: Duration,
    /// HTTP Range streaming configuration.
    pub stream_config: StreamConfig,
}

impl Default for AudioEngineConfig {
    fn default() -> Self {
        Self {
            output_buffer_ms: 250,
            output_device_id: None,
            spectrum_bars: 32,
            tick_interval: Duration::from_millis(100),
            stream_config: StreamConfig::default(),
        }
    }
}

/// Audio stream source to load into [`AudioEngine`].
pub enum AudioSource {
    /// YouTube Music network stream over HTTP Range with automatic URL refresh.
    HttpStream {
        track_id: TrackId,
        resolved: ResolvedStreamUrl,
        hint: DecodeHint,
        resolver: Option<Arc<dyn StreamUrlResolver>>,
    },
    /// In-memory audio container (cache, tests, local assets).
    Bytes {
        data: Vec<u8>,
        hint: DecodeHint,
    },
    /// Custom `MediaSource` (for example a file on disk).
    Custom {
        source: Box<dyn MediaSource>,
        hint: DecodeHint,
    },
}

/// Pre-opened audio track ready to be handed to the audio worker for crossfading.
pub struct PreparedTrack {
    track: ActiveTrack,
}

impl PreparedTrack {
    /// Returns the track identifier associated with this prepared track.
    #[must_use]
    pub fn track_id(&self) -> Option<&TrackId> {
        self.track.track_id.as_ref()
    }

    /// Returns the known or probed duration of this prepared track in milliseconds.
    #[must_use]
    pub const fn duration_ms(&self) -> u64 {
        self.track.duration_ms
    }
}

/// Playback state and lifecycle events emitted by [`AudioEngine`].
#[derive(Debug, Clone)]
pub enum AudioEngineEvent {
    StateChanged {
        status: PlaybackStatus,
        position_ms: u64,
        duration_ms: u64,
    },
    BufferedUpdated {
        track_id: Option<TrackId>,
        ranges: Vec<BufferedRange>,
    },
    /// Hook for the Crossfade plugin when the fade window approaches the end of a track.
    CrossfadePrepareNext {
        remaining_ms: u64,
    },
    /// The current track finished playing to the end.
    TrackEnded,
    /// Crossfade completed and the next track is now active.
    CrossfadeCompleted {
        track_id: Option<TrackId>,
        duration_ms: u64,
    },
    /// Hook fired ~4s before EOF when crossfade is disabled so the next track can be prepared for gapless playback.
    GaplessPrepareNext {
        remaining_ms: u64,
    },
    /// Gapless transition completed seamlessly into the pre-opened next track without stopping audio output.
    GaplessTransitioned {
        track_id: Option<TrackId>,
        duration_ms: u64,
    },
    /// Entered or exited sustained silence (Skip Silences).
    SilenceChanged(bool),
    /// Audio output device switched successfully.
    OutputDeviceChanged {
        device_id: Option<String>,
        format: OutputFormat,
    },
    /// Decoding, network, or audio output device error.
    Error(String),
}

#[allow(clippy::large_enum_variant)]
enum EngineCommand {
    LoadAndPlay {
        source: AudioSource,
        track_id: Option<TrackId>,
        known_duration_ms: Option<u64>,
        cancel_token: StreamCancelToken,
    },
    QueuePreparedCrossfade(Box<PreparedTrack>),
    CancelCrossfade,
    QueueGaplessNext(Box<PreparedTrack>),
    CancelGaplessNext,
    Play,
    Pause,
    Stop,
    Seek {
        position_ms: u64,
    },
    SwitchOutputDevice {
        device_id: Option<String>,
    },
    Shutdown,
}

struct CancelTokens {
    next_id: u64,
    primary: Option<StreamCancelToken>,
    secondary: Option<StreamCancelToken>,
}

impl CancelTokens {
    fn new() -> Self {
        Self {
            next_id: 1,
            primary: None,
            secondary: None,
        }
    }

    fn alloc(&mut self, engine_shutdown: &Arc<AtomicBool>) -> StreamCancelToken {
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        StreamCancelToken::new(id, Arc::clone(engine_shutdown))
    }

    fn cancel_all(&mut self) {
        if let Some(tok) = self.primary.take() {
            tok.cancel();
        }
        if let Some(tok) = self.secondary.take() {
            tok.cancel();
        }
    }

    fn cancel_secondary(&mut self) {
        if let Some(tok) = self.secondary.take() {
            tok.cancel();
        }
    }
}

struct SharedTelemetry {
    status: AtomicU8,
    position_ms: AtomicU64,
    duration_ms: AtomicU64,
    output_format: Mutex<OutputFormat>,
    event_subs: Mutex<Vec<Sender<AudioEngineEvent>>>,
}

impl SharedTelemetry {
    fn new(format: OutputFormat) -> Self {
        Self {
            status: AtomicU8::new(encode_status(PlaybackStatus::Stopped)),
            position_ms: AtomicU64::new(0),
            duration_ms: AtomicU64::new(0),
            output_format: Mutex::new(format),
            event_subs: Mutex::new(Vec::new()),
        }
    }

    fn set_state(&self, status: PlaybackStatus, position_ms: u64, duration_ms: u64) {
        self.status.store(encode_status(status), Ordering::Release);
        self.position_ms.store(position_ms, Ordering::Release);
        self.duration_ms.store(duration_ms, Ordering::Release);
    }

    fn publish(&self, event: AudioEngineEvent) {
        let mut subs = self
            .event_subs
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        subs.retain(|tx| tx.send(event.clone()).is_ok());
    }
}

struct AudioEngineInner {
    cmd_tx: Sender<EngineCommand>,
    dsp_tx: Sender<DspCommand>,
    telemetry: Arc<SharedTelemetry>,
    cancel_tokens: Arc<Mutex<CancelTokens>>,
    engine_shutdown: Arc<AtomicBool>,
    http_client: Client,
    runtime: Handle,
    stream_config: StreamConfig,
    analyzer: Mutex<Option<SpectrumAnalyzer>>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl Drop for AudioEngineInner {
    fn drop(&mut self) {
        self.engine_shutdown.store(true, Ordering::Release);
        {
            let mut tokens = self
                .cancel_tokens
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            tokens.cancel_all();
        }
        let _ = self.cmd_tx.send(EngineCommand::Shutdown);
        let handle = self
            .worker
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(join) = handle {
            let _ = join.join();
        }
    }
}

/// Orchestrator for the `pear-rs` audio subsystem,
/// connecting `SymphoniaDecoder`, `DspPipeline`, `ringbuf`, `CpalAudioOutput`, and `EventBus`.
#[derive(Clone)]
pub struct AudioEngine {
    inner: Arc<AudioEngineInner>,
}

impl AudioEngine {
    /// Starts the audio engine with real-time CPAL output on a dedicated OS thread.
    pub fn start(
        event_bus: EventBus,
        http_client: Client,
        runtime: Handle,
        config: AudioEngineConfig,
    ) -> AudioResult<Self> {
        let device_id = config.output_device_id.clone();
        let buffer_ms = config.output_buffer_ms;
        Self::spawn_worker(event_bus, http_client, runtime, config, move || {
            let output = CpalAudioOutput::open(device_id.as_deref(), buffer_ms)?;
            Ok(Box::new(output))
        })
    }

    /// Starts the audio engine with a custom [`AudioSink`] (such as [`crate::NullAudioSink`]).
    pub fn start_with_sink<S>(
        event_bus: EventBus,
        http_client: Client,
        runtime: Handle,
        config: AudioEngineConfig,
        sink: S,
    ) -> AudioResult<Self>
    where
        S: AudioSink + Send + 'static,
    {
        Self::spawn_worker(event_bus, http_client, runtime, config, move || {
            Ok(Box::new(sink))
        })
    }

    fn spawn_worker<F>(
        event_bus: EventBus,
        http_client: Client,
        runtime: Handle,
        config: AudioEngineConfig,
        make_sink: F,
    ) -> AudioResult<Self>
    where
        F: FnOnce() -> AudioResult<Box<dyn AudioSink>> + Send + 'static,
    {
        let (cmd_tx, cmd_rx) = flume::unbounded();
        let (init_tx, init_rx) = flume::bounded::<AudioResult<WorkerInit>>(1);
        let cancel_tokens = Arc::new(Mutex::new(CancelTokens::new()));
        let engine_shutdown = Arc::new(AtomicBool::new(false));
        let worker_cancel_tokens = Arc::clone(&cancel_tokens);
        let worker_http_client = http_client.clone();
        let worker_runtime = runtime.clone();
        let stream_config = config.stream_config.clone();

        let join = thread::Builder::new()
            .name("pear-audio-engine".to_owned())
            .spawn(move || {
                let sink = match make_sink() {
                    Ok(s) => s,
                    Err(err) => {
                        let _ = init_tx.send(Err(err));
                        return;
                    }
                };
                let format = sink.format();
                let (dsp, dsp_tx, analyzer) = DspPipeline::new(
                    format.sample_rate,
                    usize::from(format.channels),
                    config.spectrum_bars,
                );
                let telemetry = Arc::new(SharedTelemetry::new(format));
                let init = WorkerInit {
                    dsp_tx,
                    analyzer,
                    telemetry: Arc::clone(&telemetry),
                };
                if init_tx.send(Ok(init)).is_err() {
                    return;
                }

                let mut worker = EngineWorker::new(
                    sink,
                    dsp,
                    cmd_rx,
                    event_bus,
                    telemetry,
                    worker_cancel_tokens,
                    worker_http_client,
                    worker_runtime,
                    config,
                );
                worker.run();
            })
            .map_err(AudioError::Io)?;

        let init = init_rx.recv().map_err(|_| AudioError::EngineClosed)??;
        Ok(Self {
            inner: Arc::new(AudioEngineInner {
                cmd_tx,
                dsp_tx: init.dsp_tx,
                telemetry: init.telemetry,
                cancel_tokens,
                engine_shutdown,
                http_client,
                runtime,
                stream_config,
                analyzer: Mutex::new(Some(init.analyzer)),
                worker: Mutex::new(Some(join)),
            }),
        })
    }

    /// Loads an audio source and starts playback immediately.
    pub fn load_and_play(
        &self,
        source: AudioSource,
        track_id: Option<TrackId>,
        known_duration_ms: Option<u64>,
    ) -> AudioResult<()> {
        let cancel_token = {
            let mut tokens = self
                .inner
                .cancel_tokens
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            tokens.cancel_all();
            let tok = tokens.alloc(&self.inner.engine_shutdown);
            tokens.primary = Some(tok.clone());
            tok
        };
        self.send_cmd(EngineCommand::LoadAndPlay {
            source,
            track_id,
            known_duration_ms,
            cancel_token,
        })
    }

    /// Opens the next track off the audio worker thread so crossfade preparation never stalls playback.
    pub async fn prepare_track(
        &self,
        source: AudioSource,
        track_id: Option<TrackId>,
        known_duration_ms: Option<u64>,
    ) -> AudioResult<PreparedTrack> {
        let cancel_token = {
            let mut tokens = self
                .inner
                .cancel_tokens
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            tokens.cancel_secondary();
            let tok = tokens.alloc(&self.inner.engine_shutdown);
            tokens.secondary = Some(tok.clone());
            tok
        };
        let http_client = self.inner.http_client.clone();
        let runtime = self.inner.runtime.clone();
        let stream_config = self.inner.stream_config.clone();

        let track = self
            .inner
            .runtime
            .spawn_blocking(move || {
                open_track_blocking(
                    source,
                    track_id,
                    known_duration_ms,
                    cancel_token,
                    &http_client,
                    &runtime,
                    &stream_config,
                )
            })
            .await
            .map_err(|_| AudioError::EngineClosed)??;

        Ok(PreparedTrack { track })
    }

    /// Queues a pre-opened track for smooth crossfading on the audio worker thread.
    pub fn queue_prepared_crossfade(&self, track: PreparedTrack) -> AudioResult<()> {
        self.send_cmd(EngineCommand::QueuePreparedCrossfade(Box::new(track)))
    }

    /// Cancels any in-flight or queued crossfade preparation synchronously on the caller thread.
    pub fn cancel_crossfade(&self) {
        {
            let mut tokens = self
                .inner
                .cancel_tokens
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            tokens.cancel_secondary();
        }
        let _ = self.inner.cmd_tx.send(EngineCommand::CancelCrossfade);
    }

    /// Queues a pre-opened next track for seamless gapless transition at primary EOF.
    pub fn queue_gapless_next(&self, track: PreparedTrack) -> AudioResult<()> {
        self.send_cmd(EngineCommand::QueueGaplessNext(Box::new(track)))
    }

    /// Cancels any in-flight or queued gapless next-track preparation synchronously.
    pub fn cancel_gapless_next(&self) {
        {
            let mut tokens = self
                .inner
                .cancel_tokens
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            tokens.cancel_secondary();
        }
        let _ = self.inner.cmd_tx.send(EngineCommand::CancelGaplessNext);
    }

    pub fn play(&self) -> AudioResult<()> {
        self.send_cmd(EngineCommand::Play)
    }

    pub fn pause(&self) -> AudioResult<()> {
        self.send_cmd(EngineCommand::Pause)
    }

    pub fn stop(&self) -> AudioResult<()> {
        {
            let mut tokens = self
                .inner
                .cancel_tokens
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            tokens.cancel_all();
        }
        self.send_cmd(EngineCommand::Stop)
    }

    pub fn seek(&self, position_ms: u64) -> AudioResult<()> {
        self.send_cmd(EngineCommand::Seek { position_ms })
    }

    /// Sets volume in `0.0..=1.0` (non-blocking via `DspCommand`).
    pub fn set_volume(&self, volume: f32) -> AudioResult<()> {
        if !volume.is_finite() || !(0.0..=1.0).contains(&volume) {
            return Err(AudioError::InvalidDspParameter(format!(
                "volume out of range 0.0..=1.0: {volume}"
            )));
        }
        self.send_dsp(DspCommand::SetVolume(volume))
    }

    pub fn set_muted(&self, muted: bool) -> AudioResult<()> {
        self.send_dsp(DspCommand::SetMuted(muted))
    }

    /// Sets playback speed in `0.25..=4.0`.
    pub fn set_playback_speed(&self, speed: f32) -> AudioResult<()> {
        if !speed.is_finite() || !(0.25..=4.0).contains(&speed) {
            return Err(AudioError::InvalidDspParameter(format!(
                "playback speed out of range 0.25..=4.0: {speed}"
            )));
        }
        self.send_dsp(DspCommand::SetPlaybackSpeed(speed))
    }

    /// Sends a lock-free command to [`DspPipeline`].
    pub fn send_dsp(&self, cmd: DspCommand) -> AudioResult<()> {
        self.inner
            .dsp_tx
            .send(cmd)
            .map_err(|_| AudioError::EngineClosed)
    }

    /// Returns the `Sender<DspCommand>` channel for direct plugin integration.
    #[must_use]
    pub fn dsp_sender(&self) -> Sender<DspCommand> {
        self.inner.dsp_tx.clone()
    }

    /// Switches the audio output device on the fly (`None` uses the system default).
    pub fn switch_output_device(&self, device_id: Option<String>) -> AudioResult<()> {
        self.send_cmd(EngineCommand::SwitchOutputDevice { device_id })
    }

    /// Transfers ownership of the lock-free [`SpectrumAnalyzer`] to the UI visualizer.
    #[must_use]
    pub fn take_spectrum_analyzer(&self) -> Option<SpectrumAnalyzer> {
        self.inner
            .analyzer
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }

    /// Subscribes to audio engine events (`TrackEnded`, `CrossfadePrepareNext`, `BufferedUpdated`, etc.).
    #[must_use]
    pub fn subscribe_events(&self) -> Receiver<AudioEngineEvent> {
        let (tx, rx) = flume::unbounded();
        let mut subs = self
            .inner
            .telemetry
            .event_subs
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        subs.push(tx);
        rx
    }

    #[must_use]
    pub fn status(&self) -> PlaybackStatus {
        decode_status(self.inner.telemetry.status.load(Ordering::Acquire))
    }

    #[must_use]
    pub fn position_ms(&self) -> u64 {
        self.inner.telemetry.position_ms.load(Ordering::Acquire)
    }

    #[must_use]
    pub fn duration_ms(&self) -> u64 {
        self.inner.telemetry.duration_ms.load(Ordering::Acquire)
    }

    #[must_use]
    pub fn output_format(&self) -> OutputFormat {
        *self
            .inner
            .telemetry
            .output_format
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Explicitly stops the background decoding and output thread.
    pub fn shutdown(&self) {
        self.inner.engine_shutdown.store(true, Ordering::Release);
        {
            let mut tokens = self
                .inner
                .cancel_tokens
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            tokens.cancel_all();
        }
        let _ = self.inner.cmd_tx.send(EngineCommand::Shutdown);
        let handle = self
            .inner
            .worker
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(join) = handle {
            let _ = join.join();
        }
    }

    fn send_cmd(&self, cmd: EngineCommand) -> AudioResult<()> {
        self.inner
            .cmd_tx
            .send(cmd)
            .map_err(|_| AudioError::EngineClosed)
    }
}

struct WorkerInit {
    dsp_tx: Sender<DspCommand>,
    analyzer: SpectrumAnalyzer,
    telemetry: Arc<SharedTelemetry>,
}

struct ReopenableSource {
    track_id: TrackId,
    resolver: Option<Arc<dyn StreamUrlResolver>>,
    known_duration_ms: Option<u64>,
}

struct ActiveTrack {
    track_id: Option<TrackId>,
    decoder: SymphoniaDecoder,
    buffer_handle: Option<StreamBufferHandle>,
    cancel_token: StreamCancelToken,
    reopen: Option<ReopenableSource>,
    reopen_attempts: u8,
    duration_ms: u64,
    eof_reached: bool,
    crossfade_requested: bool,
    gapless_requested: bool,
    leftover_pcm: Vec<f32>,
    leftover_offset: usize,
    leftover_sample_rate: u32,
    leftover_channels: usize,
}

impl ActiveTrack {
    fn new(
        track_id: Option<TrackId>,
        decoder: SymphoniaDecoder,
        buffer_handle: Option<StreamBufferHandle>,
        cancel_token: StreamCancelToken,
        reopen: Option<ReopenableSource>,
        reopen_attempts: u8,
        known_duration_ms: Option<u64>,
    ) -> Self {
        let info = decoder.info().clone();
        let duration_ms = info.duration_ms.or(known_duration_ms).unwrap_or(0);
        Self {
            track_id,
            decoder,
            buffer_handle,
            cancel_token,
            reopen,
            reopen_attempts,
            duration_ms,
            eof_reached: false,
            crossfade_requested: false,
            gapless_requested: false,
            leftover_pcm: Vec::new(),
            leftover_offset: 0,
            leftover_sample_rate: info.sample_rate,
            leftover_channels: usize::from(info.channels).max(1),
        }
    }

    fn take_pcm_into(&mut self, out: &mut Vec<f32>) -> AudioResult<Option<(u32, usize)>> {
        out.clear();
        if self.leftover_offset < self.leftover_pcm.len() {
            out.extend_from_slice(&self.leftover_pcm[self.leftover_offset..]);
            self.leftover_pcm.clear();
            self.leftover_offset = 0;
            return Ok(Some((self.leftover_sample_rate, self.leftover_channels)));
        }
        match self.decoder.decode_next(out)? {
            Some(_) => {
                let info = self.decoder.info();
                if self.duration_ms == 0
                    && let Some(dur) = info.duration_ms
                {
                    self.duration_ms = dur;
                }
                Ok(Some((info.sample_rate, usize::from(info.channels).max(1))))
            }
            None => {
                self.eof_reached = true;
                Ok(None)
            }
        }
    }

    fn fill_matched_samples(
        &mut self,
        target_frames: usize,
        target_sr: u32,
        target_ch: usize,
        out: &mut Vec<f32>,
    ) -> AudioResult<usize> {
        out.clear();
        let needed_samples = target_frames.saturating_mul(target_ch);
        if needed_samples == 0 {
            return Ok(0);
        }
        let mut raw = Vec::new();
        while out.len() < needed_samples {
            if self.leftover_offset < self.leftover_pcm.len() {
                let avail = self.leftover_pcm.len() - self.leftover_offset;
                let take = avail.min(needed_samples - out.len());
                out.extend_from_slice(
                    &self.leftover_pcm[self.leftover_offset..self.leftover_offset + take],
                );
                self.leftover_offset += take;
                if self.leftover_offset >= self.leftover_pcm.len() {
                    self.leftover_pcm.clear();
                    self.leftover_offset = 0;
                }
                continue;
            }
            if self.eof_reached {
                break;
            }
            match self.decoder.decode_next(&mut raw)? {
                Some(_) => {
                    let info = self.decoder.info();
                    let in_sr = info.sample_rate;
                    let in_ch = usize::from(info.channels).max(1);
                    self.leftover_pcm.clear();
                    self.leftover_offset = 0;
                    self.leftover_sample_rate = target_sr;
                    self.leftover_channels = target_ch;
                    resample_linear(
                        &raw,
                        in_ch,
                        in_sr,
                        target_ch,
                        target_sr,
                        &mut self.leftover_pcm,
                    );
                }
                None => {
                    self.eof_reached = true;
                    break;
                }
            }
        }
        Ok(out.len() / target_ch)
    }
}

#[allow(clippy::too_many_arguments)]
fn open_network_stream(
    track_id: TrackId,
    resolved: ResolvedStreamUrl,
    http_client: Client,
    runtime: Handle,
    stream_config: StreamConfig,
    resolver: Option<Arc<dyn StreamUrlResolver>>,
    cancel_token: StreamCancelToken,
) -> AudioResult<(Box<dyn MediaSource>, StreamBufferHandle)> {
    if let Some(params) = resolved.sabr {
        let stream = SabrAudioStream::open_with_cancel(
            track_id,
            *params,
            resolved.content_length,
            resolved.mime_type,
            http_client,
            runtime,
            stream_config,
            resolver,
            cancel_token,
        )?;
        let handle = stream.buffer_handle();
        Ok((Box::new(stream), handle))
    } else {
        let stream = HttpRangeStream::open_with_cancel(
            track_id,
            resolved,
            http_client,
            runtime,
            stream_config,
            resolver,
            cancel_token,
        )?;
        let handle = stream.buffer_handle();
        Ok((Box::new(stream), handle))
    }
}

fn open_track_blocking(
    source: AudioSource,
    track_id: Option<TrackId>,
    known_duration_ms: Option<u64>,
    cancel_token: StreamCancelToken,
    http_client: &Client,
    runtime: &Handle,
    stream_config: &StreamConfig,
) -> AudioResult<ActiveTrack> {
    if cancel_token.is_cancelled() {
        return Err(AudioError::Cancelled);
    }
    let (decoder, buffer_handle, effective_id, reopen) = match source {
        AudioSource::HttpStream {
            track_id: stream_track_id,
            mut resolved,
            mut hint,
            resolver,
        } => {
            let mut format_changed_retried = false;
            let (dec, handle) = loop {
                if cancel_token.is_cancelled() {
                    return Err(AudioError::Cancelled);
                }
                let (media_source, handle) = match open_network_stream(
                    stream_track_id.clone(),
                    resolved,
                    http_client.clone(),
                    runtime.clone(),
                    stream_config.clone(),
                    resolver.clone(),
                    cancel_token.clone(),
                ) {
                    Ok(pair) => pair,
                    Err(_) if cancel_token.is_cancelled() => return Err(AudioError::Cancelled),
                    Err(AudioError::StreamFormatChanged { fresh, .. })
                        if !format_changed_retried =>
                    {
                        format_changed_retried = true;
                        hint = DecodeHint {
                            extension: None,
                            mime_type: fresh.mime_type.clone(),
                        };
                        resolved = *fresh;
                        continue;
                    }
                    Err(err) => return Err(err),
                };
                if hint.mime_type.is_none() {
                    hint.mime_type = handle.mime_type();
                }
                match SymphoniaDecoder::open(media_source, &hint) {
                    Ok(dec) => break (dec, handle),
                    Err(_) if cancel_token.is_cancelled() => return Err(AudioError::Cancelled),
                    Err(AudioError::StreamFormatChanged { fresh, .. })
                        if !format_changed_retried =>
                    {
                        format_changed_retried = true;
                        hint = DecodeHint {
                            extension: None,
                            mime_type: fresh.mime_type.clone(),
                        };
                        resolved = *fresh;
                    }
                    Err(err) => return Err(err),
                }
            };
            let reopen_info = ReopenableSource {
                track_id: stream_track_id.clone(),
                resolver,
                known_duration_ms,
            };
            (
                dec,
                Some(handle),
                track_id.or(Some(stream_track_id)),
                Some(reopen_info),
            )
        }
        AudioSource::Bytes { data, hint } => {
            let dec = SymphoniaDecoder::from_bytes(data, &hint)?;
            (dec, None, track_id, None)
        }
        AudioSource::Custom { source, hint } => {
            let dec = match SymphoniaDecoder::open(source, &hint) {
                Ok(dec) => dec,
                Err(_) if cancel_token.is_cancelled() => return Err(AudioError::Cancelled),
                Err(err) => return Err(err),
            };
            (dec, None, track_id, None)
        }
    };
    Ok(ActiveTrack::new(
        effective_id,
        decoder,
        buffer_handle,
        cancel_token,
        reopen,
        0,
        known_duration_ms,
    ))
}

struct CrossfadeState {
    total_frames: u64,
    elapsed_frames: u64,
}

struct EngineWorker {
    sink: Box<dyn AudioSink>,
    dsp: DspPipeline,
    cmd_rx: Receiver<EngineCommand>,
    event_bus: EventBus,
    telemetry: Arc<SharedTelemetry>,
    cancel_tokens: Arc<Mutex<CancelTokens>>,
    http_client: Client,
    runtime: Handle,
    config: AudioEngineConfig,
    status: PlaybackStatus,
    primary: Option<ActiveTrack>,
    secondary: Option<ActiveTrack>,
    secondary_is_gapless: bool,
    crossfade: Option<CrossfadeState>,
    raw_buf: Vec<f32>,
    secondary_buf: Vec<f32>,
    dsp_buf: Vec<f32>,
    pending_offset: usize,
    last_tick: Instant,
    last_buffered_emit: Instant,
    last_silent: bool,
    running: bool,
}

impl EngineWorker {
    #[allow(clippy::too_many_arguments)]
    fn new(
        sink: Box<dyn AudioSink>,
        dsp: DspPipeline,
        cmd_rx: Receiver<EngineCommand>,
        event_bus: EventBus,
        telemetry: Arc<SharedTelemetry>,
        cancel_tokens: Arc<Mutex<CancelTokens>>,
        http_client: Client,
        runtime: Handle,
        config: AudioEngineConfig,
    ) -> Self {
        let now = Instant::now();
        Self {
            sink,
            dsp,
            cmd_rx,
            event_bus,
            telemetry,
            cancel_tokens,
            http_client,
            runtime,
            config,
            status: PlaybackStatus::Stopped,
            primary: None,
            secondary: None,
            secondary_is_gapless: false,
            crossfade: None,
            raw_buf: Vec::with_capacity(4_096),
            secondary_buf: Vec::with_capacity(4_096),
            dsp_buf: Vec::with_capacity(4_096),
            pending_offset: 0,
            last_tick: now,
            last_buffered_emit: now,
            last_silent: false,
            running: true,
        }
    }

    fn run(&mut self) {
        debug!("pear-audio-engine thread started");
        while self.running {
            self.drain_commands();
            if !self.running {
                break;
            }
            self.dsp.drain_commands();
            self.check_sink_errors();

            if self.status != PlaybackStatus::Playing || self.primary.is_none() {
                match self.cmd_rx.recv_timeout(Duration::from_millis(25)) {
                    Ok(cmd) => self.handle_command(cmd),
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => break,
                }
                continue;
            }

            // 1. Flush any pending PCM samples into the ring buffer.
            if self.pending_offset < self.dsp_buf.len() {
                let written = self.sink.push_samples(&self.dsp_buf[self.pending_offset..]);
                self.pending_offset += written;
                if self.pending_offset >= self.dsp_buf.len() {
                    self.dsp_buf.clear();
                    self.pending_offset = 0;
                } else {
                    self.wait_briefly_for_buffer();
                    self.maybe_emit_tick(false);
                    continue;
                }
            }

            // 2. If the primary track reached EOF, drain the buffer or transition.
            let primary_eof = self.primary.as_ref().is_some_and(|t| t.eof_reached);
            if primary_eof {
                if self.secondary.is_some() {
                    self.promote_secondary_track();
                    continue;
                }
                if self.sink.occupied_samples() > 0 {
                    self.wait_briefly_for_buffer();
                    self.maybe_emit_tick(false);
                    continue;
                }
                self.finish_current_track();
                continue;
            }

            // 3. Decode the next packet, mix crossfade if active, and run DSP.
            self.decode_and_process_step();
            self.maybe_emit_tick(false);
            self.maybe_emit_buffered();
        }
        self.sink.set_playing(false);
        self.sink.flush();
        debug!("pear-audio-engine thread stopped");
    }

    fn wait_briefly_for_buffer(&mut self) {
        match self.cmd_rx.recv_timeout(Duration::from_millis(5)) {
            Ok(cmd) => self.handle_command(cmd),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => self.running = false,
        }
    }

    fn drain_commands(&mut self) {
        while let Ok(cmd) = self.cmd_rx.try_recv() {
            self.handle_command(cmd);
            if !self.running {
                break;
            }
        }
    }

    fn handle_command(&mut self, cmd: EngineCommand) {
        match cmd {
            EngineCommand::LoadAndPlay {
                source,
                track_id,
                known_duration_ms,
                cancel_token,
            } => {
                if cancel_token.is_cancelled() {
                    debug!(?track_id, "ignoring cancelled LoadAndPlay command");
                    return;
                }
                self.sink.set_playing(false);
                self.sink.flush();
                self.dsp_buf.clear();
                self.pending_offset = 0;
                self.secondary = None;
                self.secondary_is_gapless = false;
                self.crossfade = None;
                self.dsp.reset_state();
                self.set_status(PlaybackStatus::Buffering, 0, known_duration_ms.unwrap_or(0));

                match open_track_blocking(
                    source,
                    track_id,
                    known_duration_ms,
                    cancel_token,
                    &self.http_client,
                    &self.runtime,
                    &self.config.stream_config,
                ) {
                    Ok(track) => {
                        let dur = track.duration_ms;
                        self.primary = Some(track);
                        self.sink.set_playing(true);
                        self.set_status(PlaybackStatus::Playing, 0, dur);
                        self.maybe_emit_tick(true);
                    }
                    Err(AudioError::Cancelled) => {
                        self.primary = None;
                        debug!("track load cancelled before playback started");
                    }
                    Err(err) => {
                        self.primary = None;
                        self.report_error(err.to_string());
                    }
                }
            }
            EngineCommand::QueuePreparedCrossfade(prepared) => {
                if prepared.track.cancel_token.is_cancelled() {
                    debug!(
                        track_id = ?prepared.track.track_id,
                        "ignoring cancelled QueuePreparedCrossfade command"
                    );
                    return;
                }
                debug!(
                    track_id = ?prepared.track.track_id,
                    "queued prepared next track for crossfade"
                );
                self.secondary = Some(prepared.track);
                self.secondary_is_gapless = false;
            }
            EngineCommand::CancelCrossfade => {
                if !self.secondary_is_gapless {
                    self.secondary = None;
                    self.secondary_is_gapless = false;
                }
                self.crossfade = None;
                if let Some(p) = self.primary.as_mut() {
                    p.crossfade_requested = false;
                }
            }
            EngineCommand::QueueGaplessNext(prepared) => {
                if prepared.track.cancel_token.is_cancelled() {
                    debug!(
                        track_id = ?prepared.track.track_id,
                        "ignoring cancelled QueueGaplessNext command"
                    );
                    return;
                }
                debug!(
                    track_id = ?prepared.track.track_id,
                    "queued prepared next track for gapless transition"
                );
                self.secondary = Some(prepared.track);
                self.secondary_is_gapless = true;
            }
            EngineCommand::CancelGaplessNext => {
                if self.secondary_is_gapless {
                    self.secondary = None;
                    self.secondary_is_gapless = false;
                }
                if let Some(p) = self.primary.as_mut() {
                    p.gapless_requested = false;
                }
            }
            EngineCommand::Play => {
                if self.primary.is_some() {
                    self.sink.set_playing(true);
                    let pos = self.audible_position_ms();
                    let dur = self.current_duration_ms();
                    self.set_status(PlaybackStatus::Playing, pos, dur);
                }
            }
            EngineCommand::Pause => {
                if self.status == PlaybackStatus::Playing {
                    self.sink.set_playing(false);
                    let pos = self.audible_position_ms();
                    let dur = self.current_duration_ms();
                    self.set_status(PlaybackStatus::Paused, pos, dur);
                }
            }
            EngineCommand::Stop => {
                self.sink.set_playing(false);
                self.sink.flush();
                self.primary = None;
                self.secondary = None;
                self.secondary_is_gapless = false;
                self.crossfade = None;
                self.dsp_buf.clear();
                self.pending_offset = 0;
                self.dsp.reset_state();
                self.set_status(PlaybackStatus::Stopped, 0, 0);
                self.maybe_emit_tick(true);
            }
            EngineCommand::Seek { position_ms } => {
                let Some(track) = self.primary.as_ref() else {
                    return;
                };
                if !track.decoder.is_seekable() {
                    debug!(position_ms, "ignoring seek on non-seekable audio stream");
                    return;
                }
                self.secondary = None;
                self.secondary_is_gapless = false;
                self.crossfade = None;
                {
                    let mut tokens = self
                        .cancel_tokens
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner);
                    tokens.cancel_secondary();
                }
                let seek_res = match self.primary.as_mut() {
                    Some(track) => track.decoder.seek(position_ms),
                    None => return,
                };
                match seek_res {
                    Ok(landed_ms) => {
                        let dur = if let Some(track) = self.primary.as_mut() {
                            track.eof_reached = false;
                            track.crossfade_requested = false;
                            track.gapless_requested = false;
                            track.leftover_pcm.clear();
                            track.leftover_offset = 0;
                            track.duration_ms
                        } else {
                            0
                        };
                        self.sink.flush();
                        self.dsp_buf.clear();
                        self.pending_offset = 0;
                        self.dsp.reset_state();
                        self.telemetry.set_state(self.status, landed_ms, dur);
                        self.event_bus.publish_event(AppEvent::PlaybackPositionTick {
                            position_ms: landed_ms,
                            duration_ms: dur,
                        });
                        self.telemetry.publish(AudioEngineEvent::StateChanged {
                            status: self.status,
                            position_ms: landed_ms,
                            duration_ms: dur,
                        });
                    }
                    Err(AudioError::Cancelled) => {
                        debug!("seek cancelled");
                    }
                    Err(AudioError::StreamFormatChanged { fresh, .. }) => {
                        self.reopen_primary_with_fresh(*fresh, position_ms, true);
                    }
                    Err(err) => self.report_error(err.to_string()),
                }
            }
            EngineCommand::SwitchOutputDevice { device_id } => {
                match self.sink.switch_device(device_id.as_deref()) {
                    Ok(format) => {
                        self.dsp
                            .set_output_format(format.sample_rate, usize::from(format.channels));
                        self.dsp_buf.clear();
                        self.pending_offset = 0;
                        self.dsp.reset_state();
                        *self
                            .telemetry
                            .output_format
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner) = format;
                        let active_id = self.sink.active_device_id();
                        info!(device_id = ?active_id, ?format, "output device updated");
                        self.telemetry
                            .publish(AudioEngineEvent::OutputDeviceChanged {
                                device_id: active_id,
                                format,
                            });
                    }
                    Err(err) => self.report_error(err.to_string()),
                }
            }
            EngineCommand::Shutdown => {
                self.running = false;
            }
        }
    }

    fn reopen_primary_with_fresh(
        &mut self,
        fresh: ResolvedStreamUrl,
        target_pos_ms: u64,
        emit_seek_state: bool,
    ) {
        let Some(old) = self.primary.as_ref() else {
            return;
        };
        let prev_attempts = old.reopen_attempts;
        if prev_attempts >= 1 {
            self.report_error(
                "audio stream format changed repeatedly during URL refresh".to_owned(),
            );
            return;
        }
        let Some(reopen) = old.reopen.as_ref() else {
            self.report_error("audio stream format changed on non-reopenable source".to_owned());
            return;
        };
        let cancel_token = old.cancel_token.clone();
        let track_id = old.track_id.clone();
        let stream_track_id = reopen.track_id.clone();
        let resolver = reopen.resolver.clone();
        let known_duration_ms = reopen.known_duration_ms;

        self.dsp_buf.clear();
        self.pending_offset = 0;
        self.sink.flush();
        self.dsp.reset_state();
        self.secondary = None;
        self.secondary_is_gapless = false;
        self.crossfade = None;
        {
            let mut tokens = self
                .cancel_tokens
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            tokens.cancel_secondary();
        }

        let mut hint = DecodeHint {
            extension: None,
            mime_type: fresh.mime_type.clone(),
        };
        let (media_source, handle) = match open_network_stream(
            stream_track_id.clone(),
            fresh,
            self.http_client.clone(),
            self.runtime.clone(),
            self.config.stream_config.clone(),
            resolver.clone(),
            cancel_token.clone(),
        ) {
            Ok(pair) => pair,
            Err(AudioError::Cancelled) => {
                debug!("stream reopen cancelled");
                return;
            }
            Err(err) => {
                self.report_error(err.to_string());
                return;
            }
        };
        if hint.mime_type.is_none() {
            hint.mime_type = handle.mime_type();
        }
        let mut decoder = match SymphoniaDecoder::open(media_source, &hint) {
            Ok(d) => d,
            Err(err) if matches!(err, AudioError::Cancelled) || cancel_token.is_cancelled() => {
                debug!("decoder reopen cancelled");
                return;
            }
            Err(err) => {
                self.report_error(err.to_string());
                return;
            }
        };

        let landed_ms = if target_pos_ms > 0 {
            match decoder.seek(target_pos_ms) {
                Ok(ms) => ms,
                Err(AudioError::Cancelled) => {
                    debug!("seek after stream reopen cancelled");
                    return;
                }
                Err(err) => {
                    warn!(
                        %err,
                        target_pos_ms,
                        "seek after stream reopen failed, resuming from start"
                    );
                    0
                }
            }
        } else {
            0
        };

        let reopened_track = ActiveTrack::new(
            track_id.or(Some(stream_track_id.clone())),
            decoder,
            Some(handle),
            cancel_token,
            Some(ReopenableSource {
                track_id: stream_track_id,
                resolver,
                known_duration_ms,
            }),
            prev_attempts.saturating_add(1),
            known_duration_ms,
        );
        let dur = reopened_track.duration_ms;
        self.primary = Some(reopened_track);

        if emit_seek_state {
            self.telemetry.set_state(self.status, landed_ms, dur);
            self.event_bus.publish_event(AppEvent::PlaybackPositionTick {
                position_ms: landed_ms,
                duration_ms: dur,
            });
            self.telemetry.publish(AudioEngineEvent::StateChanged {
                status: self.status,
                position_ms: landed_ms,
                duration_ms: dur,
            });
        }
    }

    fn decode_and_process_step(&mut self) {
        let decoded = {
            let Some(primary) = self.primary.as_mut() else {
                return;
            };
            primary.take_pcm_into(&mut self.raw_buf)
        };

        let (in_sr, in_ch) = match decoded {
            Ok(Some(fmt)) => fmt,
            Ok(None) => return,
            Err(AudioError::Cancelled) => {
                debug!("primary decode cancelled");
                return;
            }
            Err(AudioError::StreamFormatChanged { fresh, .. }) => {
                let target_pos_ms = self.audible_position_ms();
                self.reopen_primary_with_fresh(*fresh, target_pos_ms, false);
                return;
            }
            Err(err) => {
                self.report_error(err.to_string());
                return;
            }
        };

        let cf_cfg = self.dsp.crossfade_config();
        self.update_crossfade_hook(cf_cfg, in_sr);

        let mut crossfade_finished = false;
        let mut drop_secondary = false;
        if let Some(cf) = self.crossfade.as_mut()
            && let Some(secondary) = self.secondary.as_mut()
        {
            let pri_frames = self.raw_buf.len() / in_ch;
            match secondary.fill_matched_samples(pri_frames, in_sr, in_ch, &mut self.secondary_buf)
            {
                Ok(sec_frames) => {
                    let total = cf.total_frames.max(1);
                    for frame_idx in 0..pri_frames {
                        let t = (cf.elapsed_frames as f32) / (total as f32);
                        let (fade_out, fade_in) = CrossfadeConfig::equal_power_gains(t);
                        let base = frame_idx * in_ch;
                        for ch in 0..in_ch {
                            let p = self.raw_buf[base + ch];
                            let s = if frame_idx < sec_frames {
                                self.secondary_buf[base + ch]
                            } else {
                                0.0
                            };
                            self.raw_buf[base + ch] = (p * fade_out + s * fade_in).clamp(-1.0, 1.0);
                        }
                        cf.elapsed_frames = cf.elapsed_frames.saturating_add(1);
                    }
                    if cf.elapsed_frames >= total {
                        crossfade_finished = true;
                    }
                }
                Err(err) => {
                    warn!(%err, "secondary crossfade track decode failed, dropping secondary");
                    drop_secondary = true;
                }
            }
        }
        if drop_secondary {
            self.secondary = None;
            self.secondary_is_gapless = false;
            self.crossfade = None;
        }

        let is_silent = self
            .dsp
            .process_block(&self.raw_buf, in_ch, in_sr, &mut self.dsp_buf);
        if is_silent != self.last_silent {
            self.last_silent = is_silent;
            self.telemetry
                .publish(AudioEngineEvent::SilenceChanged(is_silent));
        }

        let written = self.sink.push_samples(&self.dsp_buf);
        if written >= self.dsp_buf.len() {
            self.dsp_buf.clear();
            self.pending_offset = 0;
        } else {
            self.pending_offset = written;
        }

        if crossfade_finished {
            self.promote_secondary_track();
        }
    }

    fn update_crossfade_hook(&mut self, cf_cfg: CrossfadeConfig, in_sr: u32) {
        if !cf_cfg.enabled || cf_cfg.duration_ms == 0 {
            let Some(primary) = self.primary.as_mut() else {
                return;
            };
            if primary.duration_ms == 0 || primary.gapless_requested {
                return;
            }
            let remaining_ms = primary
                .duration_ms
                .saturating_sub(primary.decoder.position_ms());
            if remaining_ms <= GAPLESS_PREPARE_LEAD_MS {
                primary.gapless_requested = true;
                self.telemetry
                    .publish(AudioEngineEvent::GaplessPrepareNext { remaining_ms });
            }
            return;
        }
        let Some(primary) = self.primary.as_mut() else {
            return;
        };
        if primary.duration_ms == 0 {
            return;
        }
        let remaining_ms = primary
            .duration_ms
            .saturating_sub(primary.decoder.position_ms());
        let window_ms = u64::from(cf_cfg.duration_ms);

        if remaining_ms <= window_ms.saturating_add(CROSSFADE_PREPARE_LEAD_MS)
            && !primary.crossfade_requested
        {
            primary.crossfade_requested = true;
            self.telemetry
                .publish(AudioEngineEvent::CrossfadePrepareNext { remaining_ms });
        }
        if remaining_ms <= window_ms && self.crossfade.is_none() && self.secondary.is_some() {
            let effective_ms = remaining_ms.max(1).min(window_ms);
            let total_frames =
                ((u128::from(effective_ms) * u128::from(in_sr)) / 1_000).max(1) as u64;
            self.crossfade = Some(CrossfadeState {
                total_frames,
                elapsed_frames: 0,
            });
        }
    }

    fn promote_secondary_track(&mut self) {
        let Some(next_track) = self.secondary.take() else {
            return;
        };
        if let Some(old_primary_id) = self.primary.as_ref().map(|p| p.cancel_token.id()) {
            let mut tokens = self
                .cancel_tokens
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if tokens.primary.as_ref().map(StreamCancelToken::id) == Some(old_primary_id) {
                tokens.primary = Some(next_track.cancel_token.clone());
            }
            if tokens.secondary.as_ref().map(StreamCancelToken::id)
                == Some(next_track.cancel_token.id())
            {
                tokens.secondary = None;
            }
        }
        let track_id = next_track.track_id.clone();
        let duration_ms = next_track.duration_ms;
        let pos_ms = next_track.decoder.position_ms();
        let was_gapless = self.secondary_is_gapless;
        self.secondary_is_gapless = false;
        self.primary = Some(next_track);
        self.crossfade = None;
        self.telemetry.set_state(self.status, pos_ms, duration_ms);
        if was_gapless {
            self.telemetry
                .publish(AudioEngineEvent::GaplessTransitioned {
                    track_id,
                    duration_ms,
                });
        } else {
            self.telemetry
                .publish(AudioEngineEvent::CrossfadeCompleted {
                    track_id,
                    duration_ms,
                });
        }
        self.maybe_emit_tick(true);
    }

    fn finish_current_track(&mut self) {
        let dur = self.current_duration_ms();
        self.sink.set_playing(false);
        self.primary = None;
        self.secondary = None;
        self.secondary_is_gapless = false;
        self.crossfade = None;
        self.dsp_buf.clear();
        self.pending_offset = 0;
        self.set_status(PlaybackStatus::Stopped, dur, dur);
        self.event_bus.publish_event(AppEvent::PlaybackPositionTick {
            position_ms: dur,
            duration_ms: dur,
        });
        self.telemetry.publish(AudioEngineEvent::TrackEnded);
    }

    fn check_sink_errors(&mut self) {
        if let Some(err_msg) = self.sink.take_stream_error() {
            self.report_error(format!("output device error: {err_msg}"));
        }
    }

    fn report_error(&mut self, message: String) {
        warn!(error = %message, "audio engine error");
        self.sink.set_playing(false);
        let pos = self.audible_position_ms();
        let dur = self.current_duration_ms();
        self.set_status(PlaybackStatus::Error, pos, dur);
        self.telemetry
            .publish(AudioEngineEvent::Error(message.clone()));
        self.event_bus.publish_event(AppEvent::Toast {
            level: ToastLevel::Error,
            message,
        });
    }

    fn set_status(&mut self, status: PlaybackStatus, position_ms: u64, duration_ms: u64) {
        self.status = status;
        self.telemetry.set_state(status, position_ms, duration_ms);
        self.telemetry.publish(AudioEngineEvent::StateChanged {
            status,
            position_ms,
            duration_ms,
        });
    }

    fn audible_position_ms(&self) -> u64 {
        let Some(track) = self.primary.as_ref() else {
            return 0;
        };
        let decoded_ms = track.decoder.position_ms();
        let fmt = self.sink.format();
        let sr = u64::from(fmt.sample_rate).max(1);
        let ch = u64::from(fmt.channels).max(1);
        let queued_frames = (self.sink.occupied_samples() as u64) / ch;
        let queued_ms = ((u128::from(queued_frames) * 1_000) / u128::from(sr)) as u64;
        let scaled_queued_ms =
            ((queued_ms as f64) * f64::from(self.dsp.playback_speed())).round() as u64;
        decoded_ms.saturating_sub(scaled_queued_ms)
    }

    fn current_duration_ms(&self) -> u64 {
        self.primary.as_ref().map_or(0, |t| t.duration_ms)
    }

    fn maybe_emit_tick(&mut self, force: bool) {
        let now = Instant::now();
        if !force && now.duration_since(self.last_tick) < self.config.tick_interval {
            return;
        }
        self.last_tick = now;
        let position_ms = self.audible_position_ms();
        let duration_ms = self.current_duration_ms();
        self.telemetry.set_state(self.status, position_ms, duration_ms);
        self.event_bus.publish_event(AppEvent::PlaybackPositionTick {
            position_ms,
            duration_ms,
        });
    }

    fn maybe_emit_buffered(&mut self) {
        let now = Instant::now();
        if now.duration_since(self.last_buffered_emit) < Duration::from_millis(250) {
            return;
        }
        let Some(track) = self.primary.as_ref() else {
            return;
        };
        let Some(handle) = track.buffer_handle.as_ref() else {
            return;
        };
        self.last_buffered_emit = now;
        let ranges = handle.buffered_ranges(track.duration_ms);
        self.telemetry.publish(AudioEngineEvent::BufferedUpdated {
            track_id: track.track_id.clone(),
            ranges,
        });
    }
}

fn resample_linear(
    input: &[f32],
    in_ch: usize,
    in_sr: u32,
    out_ch: usize,
    out_sr: u32,
    out: &mut Vec<f32>,
) {
    let in_frames = input.len() / in_ch.max(1);
    if in_frames == 0 || in_sr == 0 || out_sr == 0 || out_ch == 0 {
        return;
    }
    if in_sr == out_sr && in_ch == out_ch {
        out.extend_from_slice(input);
        return;
    }
    let out_frames =
        ((u128::from(in_frames as u64) * u128::from(out_sr)) / u128::from(in_sr)).max(1) as usize;
    let ratio = f64::from(in_sr) / f64::from(out_sr);
    for frame_idx in 0..out_frames {
        let pos = (frame_idx as f64) * ratio;
        let idx0 = (pos.floor() as usize).min(in_frames - 1);
        let idx1 = (idx0 + 1).min(in_frames - 1);
        let frac = (pos - (idx0 as f64)) as f32;
        let l0 = input[idx0 * in_ch];
        let r0 = if in_ch > 1 { input[idx0 * in_ch + 1] } else { l0 };
        let l1 = input[idx1 * in_ch];
        let r1 = if in_ch > 1 { input[idx1 * in_ch + 1] } else { l1 };
        let l = l0 + (l1 - l0) * frac;
        let r = r0 + (r1 - r0) * frac;
        if out_ch == 1 {
            out.push((l + r) * 0.5);
        } else {
            out.push(l);
            out.push(r);
        }
    }
}

const fn encode_status(status: PlaybackStatus) -> u8 {
    match status {
        PlaybackStatus::Stopped => 0,
        PlaybackStatus::Buffering => 1,
        PlaybackStatus::Playing => 2,
        PlaybackStatus::Paused => 3,
        PlaybackStatus::Error => 4,
    }
}

const fn decode_status(raw: u8) -> PlaybackStatus {
    match raw {
        1 => PlaybackStatus::Buffering,
        2 => PlaybackStatus::Playing,
        3 => PlaybackStatus::Paused,
        4 => PlaybackStatus::Error,
        _ => PlaybackStatus::Stopped,
    }
}

#[cfg(test)]
mod tests {
    use std::f32::consts::PI;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    use crate::output::NullAudioSink;
    use crate::stream::ResolveUrlFuture;

    use super::*;

    fn build_sine_wav(sample_rate: u32, total_frames: usize, freq_hz: f32) -> Vec<u8> {
        let channels: u16 = 2;
        let bits_per_sample: u16 = 16;
        let block_align = channels * (bits_per_sample / 8);
        let byte_rate = sample_rate * u32::from(block_align);
        let data_size = (total_frames * usize::from(block_align)) as u32;
        let riff_size = 36 + data_size;

        let mut wav = Vec::with_capacity(44 + data_size as usize);
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&riff_size.to_le_bytes());
        wav.extend_from_slice(b"WAVE");
        wav.extend_from_slice(b"fmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&channels.to_le_bytes());
        wav.extend_from_slice(&sample_rate.to_le_bytes());
        wav.extend_from_slice(&byte_rate.to_le_bytes());
        wav.extend_from_slice(&block_align.to_le_bytes());
        wav.extend_from_slice(&bits_per_sample.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_size.to_le_bytes());

        for i in 0..total_frames {
            let s = (2.0 * PI * freq_hz * (i as f32) / (sample_rate as f32)).sin() * 0.7;
            let pcm = (s * f32::from(i16::MAX)) as i16;
            wav.extend_from_slice(&pcm.to_le_bytes());
            wav.extend_from_slice(&pcm.to_le_bytes());
        }
        wav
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

    fn wait_until(timeout: Duration, mut pred: impl FnMut() -> bool) -> bool {
        let start = Instant::now();
        while start.elapsed() < timeout {
            if pred() {
                return true;
            }
            thread::sleep(Duration::from_millis(5));
        }
        false
    }

    struct FixedOccupiedSink {
        inner: NullAudioSink,
        occupied: usize,
    }

    impl AudioSink for FixedOccupiedSink {
        fn format(&self) -> OutputFormat {
            self.inner.format()
        }
        fn active_device_id(&self) -> Option<String> {
            self.inner.active_device_id()
        }
        fn push_samples(&mut self, samples: &[f32]) -> usize {
            self.inner.push_samples(samples)
        }
        fn vacant_samples(&self) -> usize {
            self.inner.vacant_samples()
        }
        fn occupied_samples(&self) -> usize {
            self.occupied
        }
        fn set_playing(&self, playing: bool) {
            self.inner.set_playing(playing);
        }
        fn flush(&self) {
            self.inner.flush();
        }
        fn switch_device(&mut self, device_id: Option<&str>) -> AudioResult<OutputFormat> {
            self.inner.switch_device(device_id)
        }
        fn frames_played(&self) -> u64 {
            self.inner.frames_played()
        }
        fn underrun_count(&self) -> u64 {
            self.inner.underrun_count()
        }
        fn take_stream_error(&self) -> Option<String> {
            self.inner.take_stream_error()
        }
    }

    #[test]
    fn engine_plays_wav_publishes_ticks_updates_spectrum_and_ends() -> AudioResult<()> {
        let (bus, _cmd_rx) = EventBus::new();
        let bus_events = bus.subscribe_events();
        let rt = test_runtime()?;
        let captured = Arc::new(Mutex::new(Vec::<f32>::new()));
        let sink = NullAudioSink::new(48_000, 2).with_capture(Arc::clone(&captured));
        let engine = AudioEngine::start_with_sink(
            bus,
            test_client()?,
            rt.handle().clone(),
            AudioEngineConfig::default(),
            sink,
        )?;
        let engine_events = engine.subscribe_events();
        let Some(mut analyzer) = engine.take_spectrum_analyzer() else {
            return Err(AudioError::EngineClosed);
        };
        engine.send_dsp(DspCommand::SetVisualizerEnabled(true))?;
        engine.set_volume(0.9)?;

        let wav = build_sine_wav(48_000, 12_000, 1_000.0);
        engine.load_and_play(
            AudioSource::Bytes {
                data: wav,
                hint: DecodeHint::from_extension("wav"),
            },
            Some(TrackId::new("test-sine")),
            Some(250),
        )?;

        let mut saw_ended = false;
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if let Ok(ev) = engine_events.recv_timeout(Duration::from_millis(50))
                && matches!(ev, AudioEngineEvent::TrackEnded)
            {
                saw_ended = true;
                break;
            }
        }
        assert!(saw_ended, "expected TrackEnded event");

        let rendered = captured.lock().unwrap_or_else(PoisonError::into_inner);
        assert_eq!(rendered.len(), 12_000 * 2);

        let bars = analyzer.update_spectrum();
        let peak = bars.iter().copied().fold(0.0_f32, f32::max);
        assert!(peak > 0.1, "expected a visible spectrum peak, got {peak}");

        let mut saw_tick = false;
        while let Ok(ev) = bus_events.try_recv() {
            if matches!(ev, AppEvent::PlaybackPositionTick { .. }) {
                saw_tick = true;
            }
        }
        assert!(saw_tick, "expected PlaybackPositionTick event in EventBus");
        engine.shutdown();
        Ok(())
    }

    #[test]
    fn engine_supports_pause_seek_stop_and_device_switch() -> AudioResult<()> {
        let (bus, _cmd_rx) = EventBus::new();
        let rt = test_runtime()?;
        let engine = AudioEngine::start_with_sink(
            bus,
            test_client()?,
            rt.handle().clone(),
            AudioEngineConfig::default(),
            NullAudioSink::new(48_000, 2),
        )?;
        let events = engine.subscribe_events();

        // Long 10-second WAV to ensure enough time to pause and seek.
        let wav = build_sine_wav(48_000, 480_000, 440.0);
        engine.load_and_play(
            AudioSource::Bytes {
                data: wav,
                hint: DecodeHint::from_extension("wav"),
            },
            Some(TrackId::new("test-long")),
            Some(10_000),
        )?;
        engine.pause()?;
        assert!(wait_until(Duration::from_secs(2), || {
            engine.status() == PlaybackStatus::Paused
        }));

        engine.seek(3_500)?;
        assert!(wait_until(Duration::from_secs(2), || {
            (3_450..=3_500).contains(&engine.position_ms())
        }));

        engine.switch_output_device(Some("usb-dac-01".to_owned()))?;
        let mut switched = false;
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if let Ok(ev) = events.recv_timeout(Duration::from_millis(50))
                && matches!(
                    ev,
                    AudioEngineEvent::OutputDeviceChanged {
                        device_id: Some(ref id),
                        ..
                    } if id == "usb-dac-01"
                )
            {
                switched = true;
                break;
            }
        }
        assert!(switched, "expected OutputDeviceChanged event");

        engine.stop()?;
        assert!(wait_until(Duration::from_secs(2), || {
            engine.status() == PlaybackStatus::Stopped && engine.position_ms() == 0
        }));
        engine.shutdown();
        Ok(())
    }

    #[test]
    fn engine_crossfades_into_queued_next_track() -> AudioResult<()> {
        let (bus, _cmd_rx) = EventBus::new();
        let rt = test_runtime()?;
        let engine = AudioEngine::start_with_sink(
            bus,
            test_client()?,
            rt.handle().clone(),
            AudioEngineConfig::default(),
            NullAudioSink::new(48_000, 2),
        )?;
        let events = engine.subscribe_events();
        engine.send_dsp(DspCommand::SetCrossfade(CrossfadeConfig {
            enabled: true,
            duration_ms: 500,
        }))?;

        let wav_a = build_sine_wav(48_000, 96_000, 440.0);
        let wav_b = build_sine_wav(48_000, 19_200, 880.0);
        engine.load_and_play(
            AudioSource::Bytes {
                data: wav_a,
                hint: DecodeHint::from_extension("wav"),
            },
            Some(TrackId::new("track-a")),
            Some(2_000),
        )?;
        let prepared = rt.block_on(engine.prepare_track(
            AudioSource::Bytes {
                data: wav_b,
                hint: DecodeHint::from_extension("wav"),
            },
            Some(TrackId::new("track-b")),
            Some(400),
        ))?;
        engine.queue_prepared_crossfade(prepared)?;

        let mut saw_prepare = false;
        let mut saw_completed = false;
        let mut saw_ended = false;
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if let Ok(ev) = events.recv_timeout(Duration::from_millis(50)) {
                match ev {
                    AudioEngineEvent::CrossfadePrepareNext { .. } => saw_prepare = true,
                    AudioEngineEvent::CrossfadeCompleted {
                        track_id: Some(ref id),
                        ..
                    } if id.as_str() == "track-b" => saw_completed = true,
                    AudioEngineEvent::TrackEnded => {
                        saw_ended = true;
                        break;
                    }
                    _ => {}
                }
            }
        }
        assert!(saw_prepare, "expected CrossfadePrepareNext hook");
        assert!(saw_completed, "expected crossfade completion into track-b");
        assert!(saw_ended, "expected final completion of track-b");
        engine.shutdown();
        Ok(())
    }

    #[test]
    fn load_and_play_cancelled_by_shutdown_exits_promptly_without_error_status() -> AudioResult<()> {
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

        let (bus, _cmd_rx) = EventBus::new();
        let rt = test_runtime()?;
        let engine = AudioEngine::start_with_sink(
            bus,
            test_client()?,
            rt.handle().clone(),
            AudioEngineConfig::default(),
            NullAudioSink::new(48_000, 2),
        )?;
        let events = engine.subscribe_events();

        engine.load_and_play(
            AudioSource::HttpStream {
                track_id: TrackId::new("stalled-track"),
                resolved: ResolvedStreamUrl::new(format!("http://{addr}/stall")),
                hint: DecodeHint::default(),
                resolver: None,
            },
            Some(TrackId::new("stalled-track")),
            Some(10_000),
        )?;

        assert!(wait_until(Duration::from_secs(2), || {
            accepted.load(Ordering::Acquire)
        }));

        let started = Instant::now();
        engine.shutdown();
        let elapsed = started.elapsed();

        stop.store(true, Ordering::Release);
        let _ = srv.join();

        assert!(
            elapsed < Duration::from_secs(2),
            "shutdown should cancel stalled HTTP load promptly, took {elapsed:?}"
        );
        assert_ne!(engine.status(), PlaybackStatus::Error);
        while let Ok(ev) = events.try_recv() {
            assert!(
                !matches!(ev, AudioEngineEvent::Error(_)),
                "cancelled load must not emit Error event: {ev:?}"
            );
        }
        Ok(())
    }

    #[test]
    fn cancel_crossfade_cancels_inflight_prepare_track_and_clears_queued_secondary() -> AudioResult<()> {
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

        let (bus, _cmd_rx) = EventBus::new();
        let rt = test_runtime()?;
        let engine = AudioEngine::start_with_sink(
            bus,
            test_client()?,
            rt.handle().clone(),
            AudioEngineConfig::default(),
            NullAudioSink::new(48_000, 2),
        )?;

        let engine_cancel = engine.clone();
        let accepted_wait = Arc::clone(&accepted);
        let canceller = thread::spawn(move || {
            while !accepted_wait.load(Ordering::Acquire) {
                thread::sleep(Duration::from_millis(5));
            }
            thread::sleep(Duration::from_millis(20));
            engine_cancel.cancel_crossfade();
        });

        let res = rt.block_on(engine.prepare_track(
            AudioSource::HttpStream {
                track_id: TrackId::new("cf-stall"),
                resolved: ResolvedStreamUrl::new(format!("http://{addr}/cf")),
                hint: DecodeHint::default(),
                resolver: None,
            },
            Some(TrackId::new("cf-stall")),
            Some(10_000),
        ));

        stop.store(true, Ordering::Release);
        let _ = canceller.join();
        let _ = srv.join();

        assert!(matches!(res, Err(AudioError::Cancelled)));

        // CancelCrossfade also prevents a previously prepared track from being queued.
        let wav = build_sine_wav(48_000, 4_800, 440.0);
        let prepared = rt.block_on(engine.prepare_track(
            AudioSource::Bytes {
                data: wav,
                hint: DecodeHint::from_extension("wav"),
            },
            Some(TrackId::new("cf-cancelled")),
            Some(100),
        ))?;
        engine.cancel_crossfade();
        engine.queue_prepared_crossfade(prepared)?;
        assert_ne!(engine.status(), PlaybackStatus::Error);
        engine.shutdown();
        Ok(())
    }

    #[test]
    fn promote_secondary_track_does_not_clobber_newer_primary_or_secondary_tokens() -> AudioResult<()> {
        let (bus, _cmd_rx) = EventBus::new();
        let (_cmd_tx, cmd_rx) = flume::unbounded();
        let rt = test_runtime()?;
        let format = OutputFormat {
            sample_rate: 48_000,
            channels: 2,
            device_channels: 2,
        };
        let (dsp, _dsp_tx, _analyzer) = DspPipeline::new(48_000, 2, 16);
        let telemetry = Arc::new(SharedTelemetry::new(format));
        let cancel_tokens = Arc::new(Mutex::new(CancelTokens::new()));
        let shutdown = Arc::new(AtomicBool::new(false));

        let (tok_primary_old, tok_secondary_old, tok_primary_new, tok_secondary_new) = {
            let mut guard = cancel_tokens
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let p1 = guard.alloc(&shutdown);
            let s1 = guard.alloc(&shutdown);
            let p2 = guard.alloc(&shutdown);
            let s2 = guard.alloc(&shutdown);
            // Simulate concurrent load_and_play + prepare_track replacing both slots.
            guard.primary = Some(p2.clone());
            guard.secondary = Some(s2.clone());
            (p1, s1, p2, s2)
        };

        let wav = build_sine_wav(48_000, 4_800, 440.0);
        let dec_a = SymphoniaDecoder::from_bytes(wav.clone(), &DecodeHint::from_extension("wav"))?;
        let dec_b = SymphoniaDecoder::from_bytes(wav, &DecodeHint::from_extension("wav"))?;

        let mut worker = EngineWorker::new(
            Box::new(NullAudioSink::new(48_000, 2)),
            dsp,
            cmd_rx,
            bus,
            telemetry,
            Arc::clone(&cancel_tokens),
            test_client()?,
            rt.handle().clone(),
            AudioEngineConfig::default(),
        );
        worker.primary = Some(ActiveTrack::new(
            Some(TrackId::new("a")),
            dec_a,
            None,
            tok_primary_old,
            None,
            0,
            Some(100),
        ));
        worker.secondary = Some(ActiveTrack::new(
            Some(TrackId::new("b")),
            dec_b,
            None,
            tok_secondary_old,
            None,
            0,
            Some(100),
        ));

        worker.promote_secondary_track();

        let guard = cancel_tokens
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        assert_eq!(
            guard.primary.as_ref().map(StreamCancelToken::id),
            Some(tok_primary_new.id())
        );
        assert_eq!(
            guard.secondary.as_ref().map(StreamCancelToken::id),
            Some(tok_secondary_new.id())
        );
        Ok(())
    }

    #[test]
    fn reopen_primary_with_fresh_preserves_paused_state_and_enforces_attempt_limit() -> AudioResult<()> {
        let wav = build_sine_wav(48_000, 48_000, 440.0); // 1000 ms WAV
        let wav_srv = wav.clone();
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
                        let mut req = [0u8; 2048];
                        let _ = conn.read(&mut req);
                        let text = String::from_utf8_lossy(&req);
                        let mut range_start = 0usize;
                        let mut range_end = wav_srv.len().saturating_sub(1);
                        for line in text.lines() {
                            if let Some((k, v)) = line.split_once(':')
                                && k.trim().eq_ignore_ascii_case("range")
                                && let Some(b) = v.trim().strip_prefix("bytes=")
                                && let Some((s, e)) = b.split_once('-')
                                && let (Ok(sv), Ok(ev)) = (s.parse::<usize>(), e.parse::<usize>())
                            {
                                range_start = sv;
                                range_end = ev.min(wav_srv.len().saturating_sub(1));
                            }
                        }
                        let slice = &wav_srv[range_start..=range_end];
                        let total = wav_srv.len();
                        let header = format!(
                            "HTTP/1.1 206 Partial Content\r\nContent-Type: audio/wav\r\nContent-Range: bytes {range_start}-{range_end}/{total}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            slice.len()
                        );
                        let _ = conn.write_all(header.as_bytes());
                        let _ = conn.write_all(slice);
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        struct DummyResolver;
        impl StreamUrlResolver for DummyResolver {
            fn resolve_stream_url<'a>(&'a self, _track_id: &'a TrackId) -> ResolveUrlFuture<'a> {
                Box::pin(async { Err(AudioError::EngineClosed) })
            }
        }

        let (bus, _cmd_rx) = EventBus::new();
        let bus_events = bus.subscribe_events();
        let (_cmd_tx, cmd_rx) = flume::unbounded();
        let rt = test_runtime()?;
        let format = OutputFormat {
            sample_rate: 48_000,
            channels: 2,
            device_channels: 2,
        };
        let (dsp, _dsp_tx, _analyzer) = DspPipeline::new(48_000, 2, 16);
        let telemetry = Arc::new(SharedTelemetry::new(format));
        let cancel_tokens = Arc::new(Mutex::new(CancelTokens::new()));
        let shutdown = Arc::new(AtomicBool::new(false));
        let tok = StreamCancelToken::new(42, shutdown);

        let dec = SymphoniaDecoder::from_bytes(wav.clone(), &DecodeHint::from_extension("wav"))?;
        let mut worker = EngineWorker::new(
            Box::new(NullAudioSink::new(48_000, 2)),
            dsp,
            cmd_rx,
            bus,
            Arc::clone(&telemetry),
            cancel_tokens,
            test_client()?,
            rt.handle().clone(),
            AudioEngineConfig::default(),
        );
        worker.status = PlaybackStatus::Paused;
        worker.primary = Some(ActiveTrack::new(
            Some(TrackId::new("reopen-test")),
            dec,
            None,
            tok.clone(),
            Some(ReopenableSource {
                track_id: TrackId::new("reopen-test"),
                resolver: Some(Arc::new(DummyResolver)),
                known_duration_ms: Some(1_000),
            }),
            0,
            Some(1_000),
        ));

        let fresh = ResolvedStreamUrl {
            url: format!("http://{addr}/fresh.wav"),
            content_length: Some(wav.len() as u64),
            mime_type: Some("audio/wav".to_owned()),
            sabr: None,
        };
        worker.reopen_primary_with_fresh(fresh.clone(), 500, true);

        // Must preserve Paused status, inherit same cancel_token id, and increment reopen_attempts.
        assert_eq!(worker.status, PlaybackStatus::Paused);
        let primary = worker.primary.as_ref();
        assert_eq!(primary.map(|p| p.cancel_token.id()), Some(42));
        assert_eq!(primary.map(|p| p.reopen_attempts), Some(1));
        let landed = telemetry.position_ms.load(Ordering::Acquire);
        assert!((460..=500).contains(&landed), "expected landed seek near 500 ms, got {landed}");
        let mut saw_tick = false;
        while let Ok(ev) = bus_events.try_recv() {
            if matches!(ev, AppEvent::PlaybackPositionTick { position_ms, .. } if position_ms == landed) {
                saw_tick = true;
            }
        }
        assert!(saw_tick, "expected PlaybackPositionTick at {landed} ms");

        // Second reopen attempt (prev_attempts >= 1) must report error without reopening.
        worker.reopen_primary_with_fresh(fresh, 600, true);
        assert_eq!(worker.status, PlaybackStatus::Error);

        stop.store(true, Ordering::Release);
        let _ = srv.join();
        Ok(())
    }

    #[test]
    fn audible_position_ms_scales_queued_latency_by_playback_speed() -> AudioResult<()> {
        let (bus, _cmd_rx) = EventBus::new();
        let (_cmd_tx, cmd_rx) = flume::unbounded();
        let rt = test_runtime()?;
        let format = OutputFormat {
            sample_rate: 48_000,
            channels: 2,
            device_channels: 2,
        };
        let (mut dsp, dsp_tx, _analyzer) = DspPipeline::new(48_000, 2, 16);
        assert!(dsp_tx.send(DspCommand::SetPlaybackSpeed(1.5)).is_ok());
        dsp.drain_commands();

        let telemetry = Arc::new(SharedTelemetry::new(format));
        let cancel_tokens = Arc::new(Mutex::new(CancelTokens::new()));
        let shutdown = Arc::new(AtomicBool::new(false));
        let tok = StreamCancelToken::new(1, shutdown);

        // 2-second WAV, seeked to ~1000 ms.
        let wav = build_sine_wav(48_000, 96_000, 440.0);
        let mut dec = SymphoniaDecoder::from_bytes(wav, &DecodeHint::from_extension("wav"))?;
        let landed = dec.seek(1_000)?;
        assert!((960..=1_000).contains(&landed));

        // 200 ms queued in output ringbuf (9600 stereo frames = 19200 samples).
        // At 1.5x speed, 200 ms of output corresponds to 300 ms of source media -> 1000 - 300 = 700 ms.
        let sink = FixedOccupiedSink {
            inner: NullAudioSink::new(48_000, 2),
            occupied: 9_600 * 2,
        };
        let mut worker = EngineWorker::new(
            Box::new(sink),
            dsp,
            cmd_rx,
            bus,
            telemetry,
            cancel_tokens,
            test_client()?,
            rt.handle().clone(),
            AudioEngineConfig::default(),
        );
        worker.primary = Some(ActiveTrack::new(
            Some(TrackId::new("speed-pos")),
            dec,
            None,
            tok,
            None,
            0,
            Some(2_000),
        ));

        let pos = worker.audible_position_ms();
        assert_eq!(pos, landed - 300);
        Ok(())
    }

    #[test]
    fn seek_on_non_seekable_stream_keeps_playback_running() -> AudioResult<()> {
        struct NonSeekableWavSource {
            inner: std::io::Cursor<Vec<u8>>,
        }

        impl std::io::Read for NonSeekableWavSource {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                self.inner.read(buf)
            }
        }

        impl std::io::Seek for NonSeekableWavSource {
            fn seek(&mut self, _pos: std::io::SeekFrom) -> std::io::Result<u64> {
                Err(std::io::Error::new(
                    std::io::ErrorKind::Unsupported,
                    "seek unsupported",
                ))
            }
        }

        impl MediaSource for NonSeekableWavSource {
            fn is_seekable(&self) -> bool {
                false
            }

            fn byte_len(&self) -> Option<u64> {
                Some(self.inner.get_ref().len() as u64)
            }
        }

        let (bus, _cmd_rx) = EventBus::new();
        let (_cmd_tx, cmd_rx) = flume::unbounded();
        let rt = test_runtime()?;
        let format = OutputFormat {
            sample_rate: 48_000,
            channels: 2,
            device_channels: 2,
        };
        let (dsp, _dsp_tx, _analyzer) = DspPipeline::new(48_000, 2, 16);
        let telemetry = Arc::new(SharedTelemetry::new(format));
        let cancel_tokens = Arc::new(Mutex::new(CancelTokens::new()));
        let shutdown = Arc::new(AtomicBool::new(false));
        let tok = StreamCancelToken::new(1, shutdown);

        let wav = build_sine_wav(48_000, 48_000, 440.0);
        let source = NonSeekableWavSource {
            inner: std::io::Cursor::new(wav),
        };
        let dec = SymphoniaDecoder::open(Box::new(source), &DecodeHint::from_extension("wav"))?;
        assert!(!dec.is_seekable());

        let mut worker = EngineWorker::new(
            Box::new(NullAudioSink::new(48_000, 2)),
            dsp,
            cmd_rx,
            bus,
            Arc::clone(&telemetry),
            cancel_tokens,
            test_client()?,
            rt.handle().clone(),
            AudioEngineConfig::default(),
        );
        worker.status = PlaybackStatus::Playing;
        telemetry.set_state(PlaybackStatus::Playing, 0, 1_000);
        worker.sink.set_playing(true);
        worker.primary = Some(ActiveTrack::new(
            Some(TrackId::new("non-seekable")),
            dec,
            None,
            tok,
            None,
            0,
            Some(1_000),
        ));

        worker.handle_command(EngineCommand::Seek { position_ms: 500 });

        assert_eq!(worker.status, PlaybackStatus::Playing);
        assert!(worker.primary.is_some());
        assert_eq!(
            decode_status(telemetry.status.load(Ordering::Acquire)),
            PlaybackStatus::Playing
        );
        Ok(())
    }

    #[test]
    fn open_track_blocking_recovers_from_stream_format_changed_on_initial_open() -> AudioResult<()> {
        let wav = build_sine_wav(48_000, 24_000, 440.0);
        let wav_srv = wav.clone();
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
                        let mut req = [0u8; 2048];
                        let _ = conn.read(&mut req);
                        let text = String::from_utf8_lossy(&req);
                        let first_line = text.lines().next().unwrap_or("");
                        if first_line.contains("/expired.webm") {
                            let resp = "HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                            let _ = conn.write_all(resp.as_bytes());
                            continue;
                        }
                        let mut range_start = 0usize;
                        let mut range_end = wav_srv.len().saturating_sub(1);
                        for line in text.lines() {
                            if let Some((k, v)) = line.split_once(':')
                                && k.trim().eq_ignore_ascii_case("range")
                                && let Some(b) = v.trim().strip_prefix("bytes=")
                                && let Some((s, e)) = b.split_once('-')
                                && let (Ok(sv), Ok(ev)) = (s.parse::<usize>(), e.parse::<usize>())
                            {
                                range_start = sv;
                                range_end = ev.min(wav_srv.len().saturating_sub(1));
                            }
                        }
                        let slice = &wav_srv[range_start..=range_end];
                        let total = wav_srv.len();
                        let header = format!(
                            "HTTP/1.1 206 Partial Content\r\nContent-Type: audio/wav\r\nContent-Range: bytes {range_start}-{range_end}/{total}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            slice.len()
                        );
                        let _ = conn.write_all(header.as_bytes());
                        let _ = conn.write_all(slice);
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        struct FreshWavResolver {
            fresh_url: String,
            fresh_len: u64,
        }

        impl StreamUrlResolver for FreshWavResolver {
            fn resolve_stream_url<'a>(&'a self, _track_id: &'a TrackId) -> ResolveUrlFuture<'a> {
                let url = self.fresh_url.clone();
                let len = self.fresh_len;
                Box::pin(async move {
                    Ok(ResolvedStreamUrl {
                        url,
                        content_length: Some(len),
                        mime_type: Some("audio/wav".to_owned()),
                        sabr: None,
                    })
                })
            }
        }

        let rt = test_runtime()?;
        let client = test_client()?;
        let cancel = StreamCancelToken::new(7, Arc::new(AtomicBool::new(false)));
        let resolver: Arc<dyn StreamUrlResolver> = Arc::new(FreshWavResolver {
            fresh_url: format!("http://{addr}/fresh.wav"),
            fresh_len: wav.len() as u64,
        });
        let source = AudioSource::HttpStream {
            track_id: TrackId::new("fmt-change-open"),
            resolved: ResolvedStreamUrl {
                url: format!("http://{addr}/expired.webm"),
                content_length: Some(wav.len() as u64),
                mime_type: Some("audio/webm".to_owned()),
                sabr: None,
            },
            hint: DecodeHint::from_mime_type("audio/webm"),
            resolver: Some(resolver),
        };

        let track = open_track_blocking(
            source,
            Some(TrackId::new("fmt-change-open")),
            Some(500),
            cancel,
            &client,
            rt.handle(),
            &StreamConfig::default(),
        )?;

        assert_eq!(track.decoder.info().sample_rate, 48_000);
        assert_eq!(track.decoder.info().channels, 2);

        stop.store(true, Ordering::Release);
        let _ = srv.join();
        Ok(())
    }

    #[test]
    fn gapless_playback_transitions_seamlessly_without_track_ended() -> AudioResult<()> {
        let rt = test_runtime()?;
        let (bus, _cmd_rx) = EventBus::new();
        let engine = AudioEngine::start_with_sink(
            bus,
            test_client()?,
            rt.handle().clone(),
            AudioEngineConfig::default(),
            NullAudioSink::new(48_000, 2),
        )?;
        let events = engine.subscribe_events();

        // Crossfade disabled (default); 2s WAV immediately enters the 4s gapless window.
        let wav1 = build_sine_wav(48_000, 96_000, 440.0);
        let wav2 = build_sine_wav(48_000, 19_200, 660.0);
        engine.load_and_play(
            AudioSource::Bytes {
                data: wav1,
                hint: DecodeHint::from_extension("wav"),
            },
            Some(TrackId::new("gapless-1")),
            Some(2_000),
        )?;
        let prepared = rt.block_on(engine.prepare_track(
            AudioSource::Bytes {
                data: wav2,
                hint: DecodeHint::from_extension("wav"),
            },
            Some(TrackId::new("gapless-2")),
            Some(400),
        ))?;
        engine.queue_gapless_next(prepared)?;

        let mut saw_prepare = false;
        let mut saw_transitioned = false;
        let mut transitioned_id = None;
        let deadline = Instant::now() + Duration::from_secs(4);
        while Instant::now() < deadline && !saw_transitioned {
            if let Ok(ev) = events.recv_timeout(Duration::from_millis(50)) {
                match ev {
                    AudioEngineEvent::GaplessPrepareNext { .. } => saw_prepare = true,
                    AudioEngineEvent::GaplessTransitioned { track_id, .. } => {
                        saw_transitioned = true;
                        transitioned_id = track_id;
                    }
                    _ => {}
                }
            }
        }
        assert!(saw_prepare, "expected GaplessPrepareNext event");
        assert!(saw_transitioned, "expected GaplessTransitioned event");
        assert_eq!(transitioned_id, Some(TrackId::new("gapless-2")));
        engine.shutdown();
        Ok(())
    }

    #[test]
    fn cancel_gapless_next_falls_back_to_normal_track_ended() -> AudioResult<()> {
        let rt = test_runtime()?;
        let (bus, _cmd_rx) = EventBus::new();
        let engine = AudioEngine::start_with_sink(
            bus,
            test_client()?,
            rt.handle().clone(),
            AudioEngineConfig::default(),
            NullAudioSink::new(48_000, 2),
        )?;
        let events = engine.subscribe_events();

        let wav1 = build_sine_wav(48_000, 48_000, 440.0);
        let wav2 = build_sine_wav(48_000, 19_200, 660.0);
        engine.load_and_play(
            AudioSource::Bytes {
                data: wav1,
                hint: DecodeHint::from_extension("wav"),
            },
            Some(TrackId::new("gapless-only")),
            Some(1_000),
        )?;
        let prepared = rt.block_on(engine.prepare_track(
            AudioSource::Bytes {
                data: wav2,
                hint: DecodeHint::from_extension("wav"),
            },
            Some(TrackId::new("gapless-cancelled")),
            Some(400),
        ))?;
        engine.queue_gapless_next(prepared)?;
        engine.cancel_gapless_next();

        let mut saw_ended = false;
        let mut saw_gapless = false;
        let deadline = Instant::now() + Duration::from_secs(4);
        while Instant::now() < deadline && !saw_ended {
            if let Ok(ev) = events.recv_timeout(Duration::from_millis(50)) {
                match ev {
                    AudioEngineEvent::TrackEnded => saw_ended = true,
                    AudioEngineEvent::GaplessTransitioned { .. } => saw_gapless = true,
                    _ => {}
                }
            }
        }
        assert!(saw_ended, "expected TrackEnded after cancelling gapless next");
        assert!(!saw_gapless, "cancelled gapless track must not transition");
        engine.shutdown();
        Ok(())
    }
}
