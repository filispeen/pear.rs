use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use cpal::traits::{DeviceTrait as _, HostTrait as _, StreamTrait as _};
use cpal::{Device, FromSample, I24, Sample, SampleFormat, SizedSample, Stream, StreamConfig, U24};
use flume::{Receiver, Sender};
use ringbuf::traits::{Consumer as _, Observer as _, Producer as _, Split as _};
use ringbuf::{HeapCons, HeapProd, HeapRb};
use tracing::{debug, info, warn};

use crate::error::{AudioError, AudioResult};

/// Minimum output ring buffer capacity in samples.
const MIN_RING_SAMPLES: usize = 4_096;

/// Description of an available audio output device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioOutputDevice {
    pub id: String,
    pub name: String,
    pub is_default: bool,
}

/// Active audio output format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutputFormat {
    pub sample_rate: u32,
    /// Channel count of the DSP pipeline (1 or 2).
    pub channels: u16,
    /// Actual hardware channel count (may be 6 or 8 for 5.1/7.1).
    pub device_channels: u16,
}

/// Lists available OS audio output devices.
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

/// PCM output abstraction for `AudioEngine` (real CPAL or headless mock in tests).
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

/// Lock-free atomic state shared between the worker thread and the real-time CPAL callback.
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

/// Real-time audio output via CPAL with a lock-free `HeapRb<f32>` ring buffer.
///
/// The audio callback performs zero allocations, mutex locks, or syscalls.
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
    /// Opens the output device (`None` uses the system default) and starts the callback.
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
                "output device reported an invalid format (0 Hz or 0 channels)".to_owned(),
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
            .map_err(|err| AudioError::OutputDevice(format!("failed to start stream: {err}")))?;

        info!(
            device = %device_name,
            ?format,
            ?sample_format,
            ring_samples,
            "opened real-time CPAL audio output"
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

fn push_frame_aligned(producer: &mut HeapProd<f32>, samples: &[f32], channels: u16) -> usize {
    let ch = usize::from(channels).max(1);
    let limit = samples.len().min(producer.vacant_len());
    let aligned = limit - (limit % ch);
    if aligned == 0 {
        return 0;
    }
    producer.push_slice(&samples[..aligned])
}

impl AudioSink for CpalAudioOutput {
    fn format(&self) -> OutputFormat {
        self.format
    }

    fn active_device_id(&self) -> Option<String> {
        self.device_id.clone()
    }

    fn push_samples(&mut self, samples: &[f32]) -> usize {
        push_frame_aligned(&mut self.producer, samples, self.format.channels)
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
        debug!(?next_format, ?device_id, "switched audio output device on the fly");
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
            AudioError::OutputDevice("default system audio output device not found".to_owned())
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
        "audio output device '{requested}' not found"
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
            "unsupported device sample format: {other:?}"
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
        warn!("CPAL stream error: {err}");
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
        .map_err(|err| AudioError::OutputDevice(format!("failed to build CPAL stream: {err}")))
}

/// Real-time CPAL buffer fill function:
/// 0 memory allocations, 0 mutex locks, 0 syscalls.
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
        if consumer.occupied_len() >= stream_ch {
            for slot in frame.iter_mut().take(stream_ch) {
                if let Some(s) = consumer.try_pop() {
                    *slot = T::from_sample(s.clamp(-1.0, 1.0));
                } else {
                    *slot = T::EQUILIBRIUM;
                }
            }
            for extra in frame.iter_mut().skip(stream_ch) {
                *extra = T::EQUILIBRIUM;
            }
            played_frames = played_frames.saturating_add(1);
        } else {
            for slot in frame.iter_mut() {
                *slot = T::EQUILIBRIUM;
            }
            had_underrun = true;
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

/// Software headless output for deterministic `AudioEngine` testing
/// without depending on a hardware audio driver.
pub struct NullAudioSink {
    format: OutputFormat,
    device_id: Option<String>,
    playing: AtomicBool,
    frames_played: AtomicU64,
    captured: Option<Arc<std::sync::Mutex<Vec<f32>>>>,
    capacity_samples: usize,
}

impl NullAudioSink {
    /// Creates a headless output with the given sample rate and channel count.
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

    /// Enables capturing all output samples into a shared buffer for test assertions.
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

        // While paused, output is filled with silence and the buffer is not drained.
        let mut out = [9.0_f32; 4];
        fill_output_buffer(&mut out, &mut cons, &shared, &mut epoch, 2, 2);
        assert_eq!(out, [0.0, 0.0, 0.0, 0.0]);
        assert_eq!(cons.occupied_len(), 4);

        // Playing on a 4-channel device: L/R play, extra channels stay 0.
        shared.playing.store(true, Ordering::Release);
        let mut quad = [0.0_f32; 8];
        fill_output_buffer(&mut quad, &mut cons, &shared, &mut epoch, 2, 4);
        assert_eq!(quad, [0.25, -0.25, 0.0, 0.0, 0.5, -0.5, 0.0, 0.0]);
        assert_eq!(shared.frames_played.load(Ordering::Relaxed), 2);
        assert_eq!(shared.underrun_count.load(Ordering::Relaxed), 0);

        // An empty buffer during active playback records an underrun and outputs silence.
        let mut dry = [1.0_f32; 4];
        fill_output_buffer(&mut dry, &mut cons, &shared, &mut epoch, 2, 2);
        assert_eq!(dry, [0.0, 0.0, 0.0, 0.0]);
        assert_eq!(shared.underrun_count.load(Ordering::Relaxed), 1);

        // Lock-free flush immediately clears buffered samples.
        let _ = prod.push_slice(&[0.8, 0.8, 0.8, 0.8]);
        shared.flush_epoch.fetch_add(1, Ordering::AcqRel);
        let mut after_flush = [1.0_f32; 4];
        fill_output_buffer(&mut after_flush, &mut cons, &shared, &mut epoch, 2, 2);
        assert_eq!(after_flush, [0.0, 0.0, 0.0, 0.0]);
        assert_eq!(cons.occupied_len(), 0);
    }

    #[test]
    fn ringbuf_push_and_fill_preserve_stereo_frame_alignment() {
        // Odd ringbuf capacity (5) must only accept whole stereo frames (4 samples).
        let rb = HeapRb::<f32>::new(5);
        let (mut prod, mut cons) = rb.split();
        let written = push_frame_aligned(&mut prod, &[0.1, -0.1, 0.2, -0.2, 0.3, -0.3], 2);
        assert_eq!(written, 4);
        assert_eq!(cons.occupied_len(), 4);

        // Only 1 vacant slot remains; pushing another stereo frame must write 0 samples.
        let written_more = push_frame_aligned(&mut prod, &[0.3, -0.3], 2);
        assert_eq!(written_more, 0);

        // If a partial stereo frame somehow exists in the ringbuf, fill_output_buffer
        // leaves it unpopped and writes silence + underrun instead of swapping L/R.
        let _ = cons.skip(3); // 1 stray sample left
        assert_eq!(cons.occupied_len(), 1);
        let shared = CallbackState::new();
        shared.playing.store(true, Ordering::Release);
        let mut epoch = 0u64;
        let mut out = [1.0_f32; 2];
        fill_output_buffer(&mut out, &mut cons, &shared, &mut epoch, 2, 2);
        assert_eq!(out, [0.0, 0.0]);
        assert_eq!(cons.occupied_len(), 1);
        assert_eq!(shared.frames_played.load(Ordering::Relaxed), 0);
        assert_eq!(shared.underrun_count.load(Ordering::Relaxed), 1);
    }
}
