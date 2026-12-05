use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use cpal::traits::{DeviceTrait as _, HostTrait as _, StreamTrait as _};
use cpal::{Device, FromSample, I24, Sample, SampleFormat, SizedSample, Stream, StreamConfig, U24};
use flume::{Receiver, Sender};
use ringbuf::traits::{Consumer as _, Observer as _, Producer as _, Split as _};
use ringbuf::{HeapCons, HeapProd, HeapRb};
use tracing::{debug, info, warn};

use crate::error::{AudioError, AudioResult};

/// Мінімальна ємність кільцевого буфера виводу у семплах.
const MIN_RING_SAMPLES: usize = 4_096;

/// Опис доступного аудіопристрою виводу.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioOutputDevice {
    pub id: String,
    pub name: String,
    pub is_default: bool,
}

/// Активний формат аудіовиводу.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutputFormat {
    pub sample_rate: u32,
    /// Кількість каналів DSP-пайплайну (1 або 2).
    pub channels: u16,
    /// Фактична кількість каналів апаратного пристрою (може бути 6/8 для 5.1/7.1).
    pub device_channels: u16,
}

/// Повертає список доступних пристроїв виводу аудіо в ОС.
pub fn list_output_devices() -> AudioResult<Vec<AudioOutputDevice>> {
    let host = cpal::default_host();
    let default_id = host.default_output_device().and_then(|dev| dev.id().ok());
    let devices = host
        .output_devices()
        .map_err(|err| AudioError::OutputDevice(err.to_string()))?;

    let mut list = Vec::new();
    for dev in devices {
        let Ok(dev_id) = dev.id() else {
            continue;
        };
        let is_default = default_id.as_ref().is_some_and(|def| def == &dev_id);
        let name = dev
            .description()
            .map(|desc| desc.name().to_owned())
            .unwrap_or_else(|_| dev_id.to_string());
        list.push(AudioOutputDevice {
            id: dev_id.to_string(),
            name,
            is_default,
        });
    }
    Ok(list)
}

/// Абстракція виводу PCM для `AudioEngine` (реальний CPAL або headless mock у тестах).
pub trait AudioSink {
    fn format(&self) -> OutputFormat;
    fn active_device_id(&self) -> Option<String>;
    fn push_samples(&mut self, samples: &[f32]) -> usize;
    fn vacant_samples(&self) -> usize;
    fn occupied_samples(&self) -> usize;
    fn set_playing(&self, playing: bool);
    fn flush(&self);
    fn switch_device(&mut self, device_id: Option<&str>) -> AudioResult<OutputFormat>;
    fn frames_played(&self) -> u64;
    fn underrun_count(&self) -> u64;
    fn take_stream_error(&self) -> Option<String>;
}

/// Lock-free атомарний стан, спільний між worker-потоком та real-time callback CPAL.
struct CallbackState {
    playing: AtomicBool,
    flush_epoch: AtomicU64,
    frames_played: AtomicU64,
    underrun_count: AtomicU64,
}

impl CallbackState {
    fn new() -> Self {
        Self {
            playing: AtomicBool::new(false),
            flush_epoch: AtomicU64::new(0),
            frames_played: AtomicU64::new(0),
            underrun_count: AtomicU64::new(0),
        }
    }
}

/// Real-time вивід аудіо через CPAL із lock-free кільцевим буфером `HeapRb<f32>`.
///
/// У аудіо-callback немає жодних алокацій, mutex-локів або системних викликів.
pub struct CpalAudioOutput {
    _stream: Stream,
    producer: HeapProd<f32>,
    shared: Arc<CallbackState>,
    stream_error_rx: Receiver<String>,
    format: OutputFormat,
    device_id: Option<String>,
    buffer_ms: u32,
}

impl CpalAudioOutput {
    /// Відкриває пристрій виводу (`None` = системний за замовчуванням) та запускає callback.
    pub fn open(device_id: Option<&str>, buffer_ms: u32) -> AudioResult<Self> {
        let device = resolve_output_device(device_id)?;
        let resolved_id = device.id().ok().map(|id| id.to_string());
        let device_name = device
            .description()
            .map(|d| d.name().to_owned())
            .unwrap_or_else(|_| "unknown".to_owned());

        let supported = device
            .default_output_config()
            .map_err(|err| AudioError::OutputDevice(err.to_string()))?;
        let sample_format = supported.sample_format();
        let sample_rate = supported.sample_rate();
        let device_channels = supported.channels();
        if sample_rate == 0 || device_channels == 0 {
            return Err(AudioError::OutputDevice(
                "пристрій виводу повідомив некоректний формат (0 Гц або 0 каналів)".to_owned(),
            ));
        }

        let stream_channels = device_channels.clamp(1, 2);
        let format = OutputFormat {
            sample_rate,
            channels: stream_channels,
            device_channels,
        };
        let clamped_buffer_ms = buffer_ms.clamp(40, 2_000);
        let ring_samples = (((u64::from(sample_rate) * u64::from(clamped_buffer_ms)) / 1_000)
            .saturating_mul(u64::from(stream_channels)) as usize)
            .max(MIN_RING_SAMPLES);

        let rb = HeapRb::<f32>::new(ring_samples);
        let (producer, consumer) = rb.split();
        let shared = Arc::new(CallbackState::new());
        let (error_tx, stream_error_rx) = flume::bounded(8);
        let stream_config: StreamConfig = supported.into();

        let stream = build_stream_for_format(
            &device,
            &stream_config,
            sample_format,
            format,
            consumer,
            Arc::clone(&shared),
            error_tx,
        )?;
        stream
            .play()
            .map_err(|err| AudioError::OutputDevice(format!("не вдалося запустити потік: {err}")))?;

        info!(
            device = %device_name,
            ?format,
            ?sample_format,
            ring_samples,
            "відкрито real-time аудіовивід CPAL"
        );

        Ok(Self {
            _stream: stream,
            producer,
            shared,
            stream_error_rx,
            format,
            device_id: resolved_id,
            buffer_ms: clamped_buffer_ms,
        })
    }
}

impl AudioSink for CpalAudioOutput {
    fn format(&self) -> OutputFormat {
        self.format
    }

    fn active_device_id(&self) -> Option<String> {
        self.device_id.clone()
    }

    fn push_samples(&mut self, samples: &[f32]) -> usize {
        self.producer.push_slice(samples)
    }

    fn vacant_samples(&self) -> usize {
        self.producer.vacant_len()
    }

    fn occupied_samples(&self) -> usize {
        self.producer.occupied_len()
    }

    fn set_playing(&self, playing: bool) {
        self.shared.playing.store(playing, Ordering::Release);
    }

    fn flush(&self) {
        self.shared.flush_epoch.fetch_add(1, Ordering::AcqRel);
    }

    fn switch_device(&mut self, device_id: Option<&str>) -> AudioResult<OutputFormat> {
        let was_playing = self.shared.playing.load(Ordering::Acquire);
        let replacement = Self::open(device_id, self.buffer_ms)?;
        replacement.set_playing(was_playing);
        let next_format = replacement.format;
        *self = replacement;
        debug!(?next_format, ?device_id, "перемкнуто аудіопристрій виводу на льоту");
        Ok(next_format)
    }

    fn frames_played(&self) -> u64 {
        self.shared.frames_played.load(Ordering::Relaxed)
    }

    fn underrun_count(&self) -> u64 {
        self.shared.underrun_count.load(Ordering::Relaxed)
    }

    fn take_stream_error(&self) -> Option<String> {
        self.stream_error_rx.try_recv().ok()
    }
}

fn resolve_output_device(device_id: Option<&str>) -> AudioResult<Device> {
    let host = cpal::default_host();
    let Some(requested) = device_id.map(str::trim).filter(|s| !s.is_empty()) else {
        return host.default_output_device().ok_or_else(|| {
            AudioError::OutputDevice("системний аудіопристрій виводу не знайдено".to_owned())
        });
    };

    let devices = host
        .output_devices()
        .map_err(|err| AudioError::OutputDevice(err.to_string()))?;
    for dev in devices {
        if dev.id().ok().is_some_and(|id| id.to_string() == requested) {
            return Ok(dev);
        }
        if dev
            .description()
            .ok()
            .is_some_and(|desc| desc.name() == requested)
        {
            return Ok(dev);
        }
    }

    Err(AudioError::OutputDevice(format!(
        "аудіопристрій виводу '{requested}' не знайдено"
    )))
}

fn build_stream_for_format(
    device: &Device,
    config: &StreamConfig,
    sample_format: SampleFormat,
    format: OutputFormat,
    consumer: HeapCons<f32>,
    shared: Arc<CallbackState>,
    error_tx: Sender<String>,
) -> AudioResult<Stream> {
    match sample_format {
        SampleFormat::F32 => {
            build_typed_stream::<f32>(device, config, format, consumer, shared, error_tx)
        }
        SampleFormat::F64 => {
            build_typed_stream::<f64>(device, config, format, consumer, shared, error_tx)
        }
        SampleFormat::I8 => {
            build_typed_stream::<i8>(device, config, format, consumer, shared, error_tx)
        }
        SampleFormat::I16 => {
            build_typed_stream::<i16>(device, config, format, consumer, shared, error_tx)
        }
        SampleFormat::I24 => {
            build_typed_stream::<I24>(device, config, format, consumer, shared, error_tx)
        }
        SampleFormat::I32 => {
            build_typed_stream::<i32>(device, config, format, consumer, shared, error_tx)
        }
        SampleFormat::I64 => {
            build_typed_stream::<i64>(device, config, format, consumer, shared, error_tx)
        }
        SampleFormat::U8 => {
            build_typed_stream::<u8>(device, config, format, consumer, shared, error_tx)
        }
        SampleFormat::U16 => {
            build_typed_stream::<u16>(device, config, format, consumer, shared, error_tx)
        }
        SampleFormat::U24 => {
            build_typed_stream::<U24>(device, config, format, consumer, shared, error_tx)
        }
        SampleFormat::U32 => {
            build_typed_stream::<u32>(device, config, format, consumer, shared, error_tx)
        }
        SampleFormat::U64 => {
            build_typed_stream::<u64>(device, config, format, consumer, shared, error_tx)
        }
        other => Err(AudioError::OutputDevice(format!(
            "непідтримуваний формат семплів пристрою: {other:?}"
        ))),
    }
}

fn build_typed_stream<T>(
    device: &Device,
    config: &StreamConfig,
    format: OutputFormat,
    mut consumer: HeapCons<f32>,
    shared: Arc<CallbackState>,
    error_tx: Sender<String>,
) -> AudioResult<Stream>
where
    T: SizedSample + FromSample<f32>,
{
    let mut last_flush_epoch = shared.flush_epoch.load(Ordering::Acquire);
    let stream_ch = usize::from(format.channels);
    let device_ch = usize::from(format.device_channels);

    let err_fn = move |err: cpal::Error| {
        warn!("помилка потоку CPAL: {err}");
        let _ = error_tx.try_send(err.to_string());
    };

    device
        .build_output_stream(
            *config,
            move |data: &mut [T], _| {
                fill_output_buffer(
                    data,
                    &mut consumer,
                    &shared,
                    &mut last_flush_epoch,
                    stream_ch,
                    device_ch,
                );
            },
            err_fn,
            None,
        )
        .map_err(|err| AudioError::OutputDevice(format!("не вдалося створити потік CPAL: {err}")))
}

/// Real-time функція заповнення буфера CPAL:
/// 0 алокацій пам'яті, 0 mutex-локів, 0 системних викликів.
#[inline]
fn fill_output_buffer<T>(
    data: &mut [T],
    consumer: &mut HeapCons<f32>,
    shared: &CallbackState,
    last_flush_epoch: &mut u64,
    stream_ch: usize,
    device_ch: usize,
) where
    T: Sample + FromSample<f32>,
{
    let epoch = shared.flush_epoch.load(Ordering::Acquire);
    if epoch != *last_flush_epoch {
        let occupied = consumer.occupied_len();
        if occupied > 0 {
            consumer.skip(occupied);
        }
        *last_flush_epoch = epoch;
    }

    if !shared.playing.load(Ordering::Acquire) || device_ch == 0 || stream_ch == 0 {
        for sample in data.iter_mut() {
            *sample = T::EQUILIBRIUM;
        }
        return;
    }

    let mut played_frames: u64 = 0;
    let mut had_underrun = false;

    for frame in data.chunks_mut(device_ch) {
        let mut frame_complete = true;
        for slot in frame.iter_mut().take(stream_ch) {
            if let Some(s) = consumer.try_pop() {
                *slot = T::from_sample(s.clamp(-1.0, 1.0));
            } else {
                *slot = T::EQUILIBRIUM;
                frame_complete = false;
                had_underrun = true;
            }
        }
        for extra in frame.iter_mut().skip(stream_ch) {
            *extra = T::EQUILIBRIUM;
        }
        if frame_complete {
            played_frames = played_frames.saturating_add(1);
        }
    }

    if played_frames > 0 {
        shared
            .frames_played
            .fetch_add(played_frames, Ordering::Relaxed);
    }
    if had_underrun {
        shared.underrun_count.fetch_add(1, Ordering::Relaxed);
    }
}

/// Програмний headless-вивід для детермінованого тестування `AudioEngine`
/// без залежності від апаратного аудіодрайвера.
pub struct NullAudioSink {
    format: OutputFormat,
    device_id: Option<String>,
    playing: AtomicBool,
    frames_played: AtomicU64,
    captured: Option<Arc<std::sync::Mutex<Vec<f32>>>>,
    capacity_samples: usize,
}

impl NullAudioSink {
    /// Створює headless-вивід із заданою частотою дискретизації та кількістю каналів.
    #[must_use]
    pub fn new(sample_rate: u32, channels: u16) -> Self {
        let ch = channels.clamp(1, 2);
        Self {
            format: OutputFormat {
                sample_rate: sample_rate.max(8_000),
                channels: ch,
                device_channels: ch,
            },
            device_id: Some("null-default".to_owned()),
            playing: AtomicBool::new(false),
            frames_played: AtomicU64::new(0),
            captured: None,
            capacity_samples: 65_536,
        }
    }

    /// Вмикає запис усіх виведених семплів у спільний буфер для перевірки в тестах.
    #[must_use]
    pub fn with_capture(mut self, target: Arc<std::sync::Mutex<Vec<f32>>>) -> Self {
        self.captured = Some(target);
        self
    }
}

impl AudioSink for NullAudioSink {
    fn format(&self) -> OutputFormat {
        self.format
    }

    fn active_device_id(&self) -> Option<String> {
        self.device_id.clone()
    }

    fn push_samples(&mut self, samples: &[f32]) -> usize {
        if samples.is_empty() {
            return 0;
        }
        if self.playing.load(Ordering::Acquire) {
            let ch = usize::from(self.format.channels).max(1);
            let frames = (samples.len() / ch) as u64;
            self.frames_played.fetch_add(frames, Ordering::Relaxed);
            if let Some(buf) = &self.captured {
                let mut guard = buf
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                guard.extend_from_slice(samples);
            }
        }
        samples.len()
    }

    fn vacant_samples(&self) -> usize {
        self.capacity_samples
    }

    fn occupied_samples(&self) -> usize {
        0
    }

    fn set_playing(&self, playing: bool) {
        self.playing.store(playing, Ordering::Release);
    }

    fn flush(&self) {}

    fn switch_device(&mut self, device_id: Option<&str>) -> AudioResult<OutputFormat> {
        self.device_id = device_id
            .map(str::to_owned)
            .or_else(|| Some("null-default".to_owned()));
        Ok(self.format)
    }

    fn frames_played(&self) -> u64 {
        self.frames_played.load(Ordering::Relaxed)
    }

    fn underrun_count(&self) -> u64 {
        0
    }

    fn take_stream_error(&self) -> Option<String> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fill_output_buffer_handles_stereo_surround_pause_flush_and_underrun() {
        let rb = HeapRb::<f32>::new(64);
        let (mut prod, mut cons) = rb.split();
        let shared = CallbackState::new();
        let mut epoch = 0u64;

        let _ = prod.push_slice(&[0.25, -0.25, 0.5, -0.5]);

        // На паузі вихід заповнюється тишею, а буфер не спорожнюється.
        let mut out = [9.0_f32; 4];
        fill_output_buffer(&mut out, &mut cons, &shared, &mut epoch, 2, 2);
        assert_eq!(out, [0.0, 0.0, 0.0, 0.0]);
        assert_eq!(cons.occupied_len(), 4);

        // Увімкнення відтворення на 4-канальному пристрої: L/R грають, додаткові канали = 0.
        shared.playing.store(true, Ordering::Release);
        let mut quad = [0.0_f32; 8];
        fill_output_buffer(&mut quad, &mut cons, &shared, &mut epoch, 2, 4);
        assert_eq!(quad, [0.25, -0.25, 0.0, 0.0, 0.5, -0.5, 0.0, 0.0]);
        assert_eq!(shared.frames_played.load(Ordering::Relaxed), 2);
        assert_eq!(shared.underrun_count.load(Ordering::Relaxed), 0);

        // Порожній буфер при активному відтворенні фіксує underrun і видає тишу.
        let mut dry = [1.0_f32; 4];
        fill_output_buffer(&mut dry, &mut cons, &shared, &mut epoch, 2, 2);
        assert_eq!(dry, [0.0, 0.0, 0.0, 0.0]);
        assert_eq!(shared.underrun_count.load(Ordering::Relaxed), 1);

        // Lock-free flush миттєво очищує накопичені семпли.
        let _ = prod.push_slice(&[0.8, 0.8, 0.8, 0.8]);
        shared.flush_epoch.fetch_add(1, Ordering::AcqRel);
        let mut after_flush = [1.0_f32; 4];
        fill_output_buffer(&mut after_flush, &mut cons, &shared, &mut epoch, 2, 2);
        assert_eq!(after_flush, [0.0, 0.0, 0.0, 0.0]);
        assert_eq!(cons.occupied_len(), 0);
    }
}
