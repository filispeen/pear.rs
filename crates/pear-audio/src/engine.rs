use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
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
use crate::stream::{
    HttpRangeStream, ResolvedStreamUrl, StreamBufferHandle, StreamConfig, StreamUrlResolver,
};

/// Конфігурація запуску [`AudioEngine`].
#[derive(Debug, Clone)]
pub struct AudioEngineConfig {
    /// Розмір кільцевого буфера CPAL у мілісекундах (типово 250 мс).
    pub output_buffer_ms: u32,
    /// Бажаний ідентифікатор аудіопристрою виводу (`None` = системний за замовчуванням).
    pub output_device_id: Option<String>,
    /// Кількість логарифмічних смуг спектра для [`SpectrumAnalyzer`].
    pub spectrum_bars: usize,
    /// Період публікації `AppEvent::PlaybackPositionTick` у `EventBus`.
    pub tick_interval: Duration,
    /// Налаштування HTTP Range streaming.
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

/// Джерело аудіопотоку для завантаження в [`AudioEngine`].
pub enum AudioSource {
    /// Мережевий потік YouTube Music через HTTP Range із автооновленням URL.
    HttpStream {
        track_id: TrackId,
        resolved: ResolvedStreamUrl,
        hint: DecodeHint,
        resolver: Option<Arc<dyn StreamUrlResolver>>,
    },
    /// Аудіоконтейнер у пам'яті (кеш, тести, локальні ресурси).
    Bytes {
        data: Vec<u8>,
        hint: DecodeHint,
    },
    /// Довільне джерело `MediaSource` (наприклад, файл на диску).
    Custom {
        source: Box<dyn MediaSource>,
        hint: DecodeHint,
    },
}

/// Події стану та життєвого циклу відтворення від [`AudioEngine`].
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
    /// Хук для плагіна Crossfade: наблизилося вікно зведення перед кінцем треку.
    CrossfadePrepareNext {
        remaining_ms: u64,
    },
    /// Поточний трек повністю дограв до кінця.
    TrackEnded,
    /// Зведення crossfade завершилося — наступний трек став активним.
    CrossfadeCompleted {
        track_id: Option<TrackId>,
        duration_ms: u64,
    },
    /// Спрацювання або вихід із режиму тривалої тиші (Skip Silences).
    SilenceChanged(bool),
    /// Успішне перемикання пристрою виводу аудіо.
    OutputDeviceChanged {
        device_id: Option<String>,
        format: OutputFormat,
    },
    /// Помилка декодування, мережі або аудіопристрою.
    Error(String),
}

enum EngineCommand {
    LoadAndPlay {
        source: AudioSource,
        track_id: Option<TrackId>,
        known_duration_ms: Option<u64>,
    },
    QueueCrossfadeNext {
        source: AudioSource,
        track_id: Option<TrackId>,
        known_duration_ms: Option<u64>,
    },
    Play,
    Pause,
    Stop,
    Seek { position_ms: u64 },
    SwitchOutputDevice { device_id: Option<String> },
    Shutdown,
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
    analyzer: Mutex<Option<SpectrumAnalyzer>>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl Drop for AudioEngineInner {
    fn drop(&mut self) {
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

/// Оркестратор аудіо-підсистеми `pear-rs`:
/// `SymphoniaDecoder` ↔ `DspPipeline` ↔ `ringbuf` ↔ `CpalAudioOutput` ↔ `EventBus`.
#[derive(Clone)]
pub struct AudioEngine {
    inner: Arc<AudioEngineInner>,
}

impl AudioEngine {
    /// Запускає аудіо-рушій із реальним real-time виводом CPAL у виділеному OS-потоці.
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

    /// Запускає аудіо-рушій із довільним реалізатором [`AudioSink`] (наприклад [`crate::NullAudioSink`]).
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
                    http_client,
                    runtime,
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
                analyzer: Mutex::new(Some(init.analyzer)),
                worker: Mutex::new(Some(join)),
            }),
        })
    }

    /// Завантажує аудіоджерело та одразу починає відтворення.
    pub fn load_and_play(
        &self,
        source: AudioSource,
        track_id: Option<TrackId>,
        known_duration_ms: Option<u64>,
    ) -> AudioResult<()> {
        self.send_cmd(EngineCommand::LoadAndPlay {
            source,
            track_id,
            known_duration_ms,
        })
    }

    /// Попередньо завантажує наступний трек для плавного зведення (Crossfade).
    pub fn queue_crossfade_next(
        &self,
        source: AudioSource,
        track_id: Option<TrackId>,
        known_duration_ms: Option<u64>,
    ) -> AudioResult<()> {
        self.send_cmd(EngineCommand::QueueCrossfadeNext {
            source,
            track_id,
            known_duration_ms,
        })
    }

    pub fn play(&self) -> AudioResult<()> {
        self.send_cmd(EngineCommand::Play)
    }

    pub fn pause(&self) -> AudioResult<()> {
        self.send_cmd(EngineCommand::Pause)
    }

    pub fn stop(&self) -> AudioResult<()> {
        self.send_cmd(EngineCommand::Stop)
    }

    pub fn seek(&self, position_ms: u64) -> AudioResult<()> {
        self.send_cmd(EngineCommand::Seek { position_ms })
    }

    /// Встановлює гучність у діапазоні `0.0..=1.0` (неблокуюче через `DspCommand`).
    pub fn set_volume(&self, volume: f32) -> AudioResult<()> {
        if !volume.is_finite() || !(0.0..=1.0).contains(&volume) {
            return Err(AudioError::InvalidDspParameter(format!(
                "гучність поза діапазоном 0.0..=1.0: {volume}"
            )));
        }
        self.send_dsp(DspCommand::SetVolume(volume))
    }

    pub fn set_muted(&self, muted: bool) -> AudioResult<()> {
        self.send_dsp(DspCommand::SetMuted(muted))
    }

    /// Встановлює швидкість відтворення у діапазоні `0.25..=4.0`.
    pub fn set_playback_speed(&self, speed: f32) -> AudioResult<()> {
        if !speed.is_finite() || !(0.25..=4.0).contains(&speed) {
            return Err(AudioError::InvalidDspParameter(format!(
                "швидкість відтворення поза діапазоном 0.25..=4.0: {speed}"
            )));
        }
        self.send_dsp(DspCommand::SetPlaybackSpeed(speed))
    }

    /// Надсилає довільну lock-free команду в [`DspPipeline`].
    pub fn send_dsp(&self, cmd: DspCommand) -> AudioResult<()> {
        self.inner
            .dsp_tx
            .send(cmd)
            .map_err(|_| AudioError::EngineClosed)
    }

    /// Повертає канал `Sender<DspCommand>` для прямої інтеграції з плагінами.
    #[must_use]
    pub fn dsp_sender(&self) -> Sender<DspCommand> {
        self.inner.dsp_tx.clone()
    }

    /// Перемикає пристрій виводу аудіо на льоту (`None` = системний за замовчуванням).
    pub fn switch_output_device(&self, device_id: Option<String>) -> AudioResult<()> {
        self.send_cmd(EngineCommand::SwitchOutputDevice { device_id })
    }

    /// Передає володіння lock-free [`SpectrumAnalyzer`] UI-візуалізатору.
    #[must_use]
    pub fn take_spectrum_analyzer(&self) -> Option<SpectrumAnalyzer> {
        self.inner
            .analyzer
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }

    /// Підписується на події аудіо-рушія (`TrackEnded`, `CrossfadePrepareNext`, `BufferedUpdated` тощо).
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

    /// Явно зупиняє фоновий потік декодування та виводу.
    pub fn shutdown(&self) {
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

struct ActiveTrack {
    track_id: Option<TrackId>,
    decoder: SymphoniaDecoder,
    buffer_handle: Option<StreamBufferHandle>,
    duration_ms: u64,
    eof_reached: bool,
    crossfade_requested: bool,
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
        known_duration_ms: Option<u64>,
    ) -> Self {
        let info = decoder.info().clone();
        let duration_ms = info.duration_ms.or(known_duration_ms).unwrap_or(0);
        Self {
            track_id,
            decoder,
            buffer_handle,
            duration_ms,
            eof_reached: false,
            crossfade_requested: false,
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
                out.extend_from_slice(&self.leftover_pcm[self.leftover_offset..self.leftover_offset + take]);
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
                    resample_linear(&raw, in_ch, in_sr, target_ch, target_sr, &mut self.leftover_pcm);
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
    http_client: Client,
    runtime: Handle,
    config: AudioEngineConfig,
    status: PlaybackStatus,
    primary: Option<ActiveTrack>,
    secondary: Option<ActiveTrack>,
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
            http_client,
            runtime,
            config,
            status: PlaybackStatus::Stopped,
            primary: None,
            secondary: None,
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
        debug!("потік pear-audio-engine запущено");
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

            // 1. Якщо є незаписаний залишок PCM — дописуємо в кільцевий буфер.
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

            // 2. Якщо основний трек уже на EOF — дограємо залишок у буфері або перемикаємося.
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

            // 3. Декодуємо черговий пакет, змішуємо crossfade за потреби і проганяємо через DSP.
            self.decode_and_process_step();
            self.maybe_emit_tick(false);
            self.maybe_emit_buffered();
        }
        self.sink.set_playing(false);
        self.sink.flush();
        debug!("потік pear-audio-engine зупинено");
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
            } => {
                self.sink.set_playing(false);
                self.sink.flush();
                self.dsp_buf.clear();
                self.pending_offset = 0;
                self.secondary = None;
                self.crossfade = None;
                self.dsp.reset_state();
                self.set_status(PlaybackStatus::Buffering, 0, known_duration_ms.unwrap_or(0));

                match self.open_track(source, track_id, known_duration_ms) {
                    Ok(track) => {
                        let dur = track.duration_ms;
                        self.primary = Some(track);
                        self.sink.set_playing(true);
                        self.set_status(PlaybackStatus::Playing, 0, dur);
                        self.maybe_emit_tick(true);
                    }
                    Err(err) => {
                        self.primary = None;
                        self.report_error(err.to_string());
                    }
                }
            }
            EngineCommand::QueueCrossfadeNext {
                source,
                track_id,
                known_duration_ms,
            } => match self.open_track(source, track_id, known_duration_ms) {
                Ok(track) => {
                    debug!(track_id = ?track.track_id, "підготовлено наступний трек для crossfade");
                    self.secondary = Some(track);
                }
                Err(err) => {
                    warn!("не вдалося підготувати трек для crossfade: {err}");
                }
            },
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
                self.crossfade = None;
                self.dsp_buf.clear();
                self.pending_offset = 0;
                self.dsp.reset_state();
                self.set_status(PlaybackStatus::Stopped, 0, 0);
                self.maybe_emit_tick(true);
            }
            EngineCommand::Seek { position_ms } => {
                if let Some(track) = self.primary.as_mut() {
                    match track.decoder.seek(position_ms) {
                        Ok(landed_ms) => {
                            track.eof_reached = false;
                            track.crossfade_requested = false;
                            track.leftover_pcm.clear();
                            track.leftover_offset = 0;
                            self.crossfade = None;
                            self.sink.flush();
                            self.dsp_buf.clear();
                            self.pending_offset = 0;
                            self.dsp.reset_state();
                            let dur = track.duration_ms;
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
                        Err(err) => self.report_error(err.to_string()),
                    }
                }
            }
            EngineCommand::SwitchOutputDevice { device_id } => {
                match self.sink.switch_device(device_id.as_deref()) {
                    Ok(format) => {
                        self.dsp
                            .set_output_format(format.sample_rate, usize::from(format.channels));
                        *self
                            .telemetry
                            .output_format
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner) = format;
                        let active_id = self.sink.active_device_id();
                        info!(device_id = ?active_id, ?format, "пристрій виводу оновлено");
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

    fn open_track(
        &self,
        source: AudioSource,
        track_id: Option<TrackId>,
        known_duration_ms: Option<u64>,
    ) -> AudioResult<ActiveTrack> {
        let (decoder, buffer_handle, effective_id) = match source {
            AudioSource::HttpStream {
                track_id: stream_track_id,
                resolved,
                mut hint,
                resolver,
            } => {
                let stream = HttpRangeStream::open(
                    stream_track_id.clone(),
                    resolved,
                    self.http_client.clone(),
                    self.runtime.clone(),
                    self.config.stream_config.clone(),
                    resolver,
                )?;
                let handle = stream.buffer_handle();
                if hint.mime_type.is_none() {
                    hint.mime_type = handle.mime_type();
                }
                let dec = SymphoniaDecoder::open(Box::new(stream), &hint)?;
                (dec, Some(handle), track_id.or(Some(stream_track_id)))
            }
            AudioSource::Bytes { data, hint } => {
                let dec = SymphoniaDecoder::from_bytes(data, &hint)?;
                (dec, None, track_id)
            }
            AudioSource::Custom { source, hint } => {
                let dec = SymphoniaDecoder::open(source, &hint)?;
                (dec, None, track_id)
            }
        };
        Ok(ActiveTrack::new(
            effective_id,
            decoder,
            buffer_handle,
            known_duration_ms,
        ))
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
            Err(err) => {
                self.report_error(err.to_string());
                return;
            }
        };

        let cf_cfg = self.dsp.crossfade_config();
        self.update_crossfade_hook(cf_cfg, in_sr);

        let mut crossfade_finished = false;
        if let Some(cf) = self.crossfade.as_mut()
            && let Some(secondary) = self.secondary.as_mut()
        {
            let pri_frames = self.raw_buf.len() / in_ch;
            if let Ok(sec_frames) =
                secondary.fill_matched_samples(pri_frames, in_sr, in_ch, &mut self.secondary_buf)
            {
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

        if remaining_ms <= window_ms && !primary.crossfade_requested {
            primary.crossfade_requested = true;
            self.telemetry
                .publish(AudioEngineEvent::CrossfadePrepareNext { remaining_ms });
        }
        if remaining_ms <= window_ms && self.crossfade.is_none() && self.secondary.is_some() {
            let effective_ms = remaining_ms.max(1).min(window_ms);
            let total_frames = ((u128::from(effective_ms) * u128::from(in_sr)) / 1_000).max(1) as u64;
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
        let track_id = next_track.track_id.clone();
        let duration_ms = next_track.duration_ms;
        let pos_ms = next_track.decoder.position_ms();
        self.primary = Some(next_track);
        self.crossfade = None;
        self.telemetry.set_state(self.status, pos_ms, duration_ms);
        self.telemetry
            .publish(AudioEngineEvent::CrossfadeCompleted {
                track_id,
                duration_ms,
            });
        self.maybe_emit_tick(true);
    }

    fn finish_current_track(&mut self) {
        let dur = self.current_duration_ms();
        self.sink.set_playing(false);
        self.primary = None;
        self.secondary = None;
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
            self.report_error(format!("помилка пристрою виводу: {err_msg}"));
        }
    }

    fn report_error(&mut self, message: String) {
        warn!(error = %message, "помилка аудіо-рушія");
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
        decoded_ms.saturating_sub(queued_ms)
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
    let out_frames = ((u128::from(in_frames as u64) * u128::from(out_sr)) / u128::from(in_sr)).max(1) as usize;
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

    use crate::output::NullAudioSink;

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
        tokio::runtime::Builder::new_current_thread()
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
        assert!(saw_ended, "очікувалася подія TrackEnded");

        let rendered = captured.lock().unwrap_or_else(PoisonError::into_inner);
        assert_eq!(rendered.len(), 12_000 * 2);

        let bars = analyzer.update_spectrum();
        let peak = bars.iter().copied().fold(0.0_f32, f32::max);
        assert!(peak > 0.1, "очікувався помітний пік спектра, отримано {peak}");

        let mut saw_tick = false;
        while let Ok(ev) = bus_events.try_recv() {
            if matches!(ev, AppEvent::PlaybackPositionTick { .. }) {
                saw_tick = true;
            }
        }
        assert!(saw_tick, "очікувалася подія PlaybackPositionTick у EventBus");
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

        // Довгий 10-секундний WAV, щоб гарантовано встигнути поставити на паузу й перемотати.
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
            engine.position_ms() == 3_500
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
        assert!(switched, "очікувалася подія OutputDeviceChanged");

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
        engine.queue_crossfade_next(
            AudioSource::Bytes {
                data: wav_b,
                hint: DecodeHint::from_extension("wav"),
            },
            Some(TrackId::new("track-b")),
            Some(400),
        )?;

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
        assert!(saw_prepare, "очікувався хук CrossfadePrepareNext");
        assert!(saw_completed, "очікувалося завершення crossfade у track-b");
        assert!(saw_ended, "очікувалося фінальне завершення track-b");
        engine.shutdown();
        Ok(())
    }
}
