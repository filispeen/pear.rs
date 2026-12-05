use std::io::{self, Cursor};
use std::sync::OnceLock;

use symphonia::core::codecs::audio::{AudioDecoder, AudioDecoderOptions};
use symphonia::core::codecs::registry::CodecRegistry;
use symphonia::core::common::Tier;
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo, TrackType};
use symphonia::core::io::{MediaSource, MediaSourceStream, MediaSourceStreamOptions};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::units::Time;
use symphonia_opus::OpusDecoder;
use tracing::{debug, warn};

use crate::error::{AudioError, AudioResult};

static CODEC_REGISTRY: OnceLock<CodecRegistry> = OnceLock::new();

/// Глобальний реєстр кодеків Symphonia із 100% pure-Rust `OpusDecoder` та
/// стандартними декодерами (AAC, MP3, FLAC, Vorbis, PCM).
#[must_use]
pub fn codec_registry() -> &'static CodecRegistry {
    CODEC_REGISTRY.get_or_init(|| {
        let mut codecs = CodecRegistry::new();
        symphonia::default::register_enabled_codecs(&mut codecs);
        codecs.register_audio_decoder_at_tier::<OpusDecoder>(Tier::Fallback);
        codecs
    })
}

/// Параметри відкритої аудіодоріжки.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioStreamInfo {
    pub sample_rate: u32,
    pub channels: u16,
    pub duration_ms: Option<u64>,
    pub num_frames: Option<u64>,
    pub codec_name: String,
}

/// Підказки формату контейнера для прискорення розпізнавання Symphonia.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DecodeHint {
    pub extension: Option<String>,
    pub mime_type: Option<String>,
}

impl DecodeHint {
    /// Створює підказку за розширенням контейнера (наприклад `"webm"`, `"m4a"`, `"wav"`).
    #[must_use]
    pub fn from_extension(ext: impl Into<String>) -> Self {
        Self {
            extension: Some(ext.into()),
            mime_type: None,
        }
    }

    /// Створює підказку за MIME-типом (наприклад `"audio/webm"`, `"audio/mp4"`).
    #[must_use]
    pub fn from_mime_type(mime: impl Into<String>) -> Self {
        Self {
            extension: None,
            mime_type: Some(mime.into()),
        }
    }

    fn to_symphonia_hint(&self) -> Hint {
        let mut hint = Hint::new();
        if let Some(ext) = &self.extension {
            hint.with_extension(ext);
        }
        if let Some(mime) = &self.mime_type {
            hint.mime_type(mime);
        }
        hint
    }
}

/// Один декодований пакет interleaved `f32` PCM.
#[derive(Debug, Clone)]
pub struct DecodedPacket {
    /// Інтерлівні семпли `f32` довжиною `frames * channels`.
    pub samples: Vec<f32>,
    pub sample_rate: u32,
    pub channels: u16,
    pub frames: usize,
    /// Позиція кінця пакета в мілісекундах.
    pub position_ms: u64,
}

/// Декодер аудіопотоків на базі `symphonia 0.6` + `symphonia-opus`.
pub struct SymphoniaDecoder {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    track_id: u32,
    info: AudioStreamInfo,
    position_frames: u64,
}

impl SymphoniaDecoder {
    /// Відкриває довільний [`MediaSource`] (наприклад [`crate::HttpRangeStream`]
    /// або локальний файл), визначає аудіодоріжку та створює декодер.
    pub fn open(source: Box<dyn MediaSource>, decode_hint: &DecodeHint) -> AudioResult<Self> {
        let mss = MediaSourceStream::new(source, MediaSourceStreamOptions::default());
        let hint = decode_hint.to_symphonia_hint();
        let format = symphonia::default::get_probe()
            .probe(
                &hint,
                mss,
                FormatOptions::default(),
                MetadataOptions::default(),
            )
            .map_err(|err| AudioError::Decode(format!("не вдалося розпізнати контейнер: {err}")))?;

        let track = format
            .default_track(TrackType::Audio)
            .or_else(|| {
                format
                    .tracks()
                    .iter()
                    .find(|t| t.codec_params.as_ref().and_then(|p| p.audio()).is_some())
            })
            .ok_or(AudioError::NoAudioTrack)?;

        let track_id = track.id;
        let num_frames = track.num_frames;
        let audio_params = track
            .codec_params
            .as_ref()
            .and_then(|p| p.audio())
            .ok_or(AudioError::NoAudioTrack)?
            .clone();

        let decoder = codec_registry()
            .make_audio_decoder(&audio_params, &AudioDecoderOptions::default())
            .map_err(|err| AudioError::Decode(format!("не вдалося створити декодер: {err}")))?;

        let sample_rate = audio_params.sample_rate.unwrap_or(48_000);
        let channels = audio_params
            .channels
            .as_ref()
            .and_then(|ch| u16::try_from(ch.count()).ok())
            .filter(|&c| c > 0)
            .unwrap_or(2);
        let duration_ms = calc_duration_ms(num_frames, sample_rate);
        let codec_name = format!("{:?}", audio_params.codec);

        let info = AudioStreamInfo {
            sample_rate,
            channels,
            duration_ms,
            num_frames,
            codec_name,
        };
        debug!(?info, track_id, "відкрито аудіодекодер Symphonia");

        Ok(Self {
            format,
            decoder,
            track_id,
            info,
            position_frames: 0,
        })
    }

    /// Зручний конструктор для декодування аудіоконтейнера з буфера в пам'яті.
    pub fn from_bytes(bytes: Vec<u8>, decode_hint: &DecodeHint) -> AudioResult<Self> {
        Self::open(Box::new(Cursor::new(bytes)), decode_hint)
    }

    /// Повертає метадані відкритої аудіодоріжки.
    #[must_use]
    pub const fn info(&self) -> &AudioStreamInfo {
        &self.info
    }

    /// Поточна позиція декодера в мілісекундах.
    #[must_use]
    pub fn position_ms(&self) -> u64 {
        frames_to_ms(self.position_frames, self.info.sample_rate)
    }

    /// Декодує наступний пакет аудіо в `out` як interleaved `f32` PCM.
    ///
    /// Повертає `Ok(Some(frames))` або `Ok(None)` при досягненні кінця потоку (EOF).
    /// Буфер `out` очищується перед записом, але зберігає виділену місткість.
    pub fn decode_next(&mut self, out: &mut Vec<f32>) -> AudioResult<Option<usize>> {
        out.clear();
        loop {
            let packet = match self.format.next_packet() {
                Ok(Some(packet)) => packet,
                Ok(None) => return Ok(None),
                Err(SymphoniaError::IoError(err)) if err.kind() == io::ErrorKind::UnexpectedEof => {
                    return Ok(None);
                }
                Err(SymphoniaError::ResetRequired) => {
                    self.decoder.reset();
                    continue;
                }
                Err(err) => return Err(AudioError::Decode(err.to_string())),
            };

            if packet.track_id != self.track_id {
                continue;
            }

            match self.decoder.decode(&packet) {
                Ok(decoded) => {
                    let frames = decoded.frames();
                    if frames == 0 {
                        continue;
                    }
                    let spec = decoded.spec();
                    let rate = spec.rate();
                    if rate > 0 {
                        self.info.sample_rate = rate;
                        if self.info.duration_ms.is_none() {
                            self.info.duration_ms = calc_duration_ms(self.info.num_frames, rate);
                        }
                    }
                    let channels = u16::try_from(spec.channels().count()).unwrap_or(self.info.channels);
                    if channels > 0 {
                        self.info.channels = channels;
                    }

                    decoded.copy_to_vec_interleaved(out);
                    self.position_frames = self.position_frames.saturating_add(frames as u64);
                    return Ok(Some(frames));
                }
                Err(SymphoniaError::DecodeError(msg)) => {
                    warn!("пропущено пошкоджений аудіопакет: {msg}");
                }
                Err(SymphoniaError::ResetRequired) => {
                    self.decoder.reset();
                }
                Err(SymphoniaError::IoError(err)) if err.kind() == io::ErrorKind::UnexpectedEof => {
                    return Ok(None);
                }
                Err(err) => return Err(AudioError::Decode(err.to_string())),
            }
        }
    }

    /// Декодує наступний пакет і повертає його як володіючий [`DecodedPacket`].
    pub fn next_packet(&mut self) -> AudioResult<Option<DecodedPacket>> {
        let mut samples = Vec::new();
        let Some(frames) = self.decode_next(&mut samples)? else {
            return Ok(None);
        };
        Ok(Some(DecodedPacket {
            samples,
            sample_rate: self.info.sample_rate,
            channels: self.info.channels,
            frames,
            position_ms: self.position_ms(),
        }))
    }

    /// Виконує точне перемотування до `position_ms` та скидає внутрішній стан декодера.
    pub fn seek(&mut self, position_ms: u64) -> AudioResult<u64> {
        let clamped_ms = self
            .info
            .duration_ms
            .map_or(position_ms, |dur| position_ms.min(dur));
        let target = Time::try_from_nanos_u128(u128::from(clamped_ms) * 1_000_000).ok_or_else(
            || AudioError::Decode(format!("позиція seek {clamped_ms} мс виходить за межі Time")),
        )?;
        self.format
            .seek(
                SeekMode::Accurate,
                SeekTo::Time {
                    time: target,
                    track_id: Some(self.track_id),
                },
            )
            .map_err(|err| AudioError::Decode(format!("помилка seek до {clamped_ms} мс: {err}")))?;

        self.decoder.reset();
        self.position_frames = ms_to_frames(clamped_ms, self.info.sample_rate);
        debug!(position_ms = clamped_ms, "виконано seek аудіодекодера");
        Ok(clamped_ms)
    }
}

fn calc_duration_ms(num_frames: Option<u64>, sample_rate: u32) -> Option<u64> {
    let frames = num_frames?;
    if sample_rate == 0 {
        return None;
    }
    Some(frames_to_ms(frames, sample_rate))
}

fn frames_to_ms(frames: u64, sample_rate: u32) -> u64 {
    if sample_rate == 0 {
        return 0;
    }
    ((u128::from(frames) * 1_000) / u128::from(sample_rate)) as u64
}

fn ms_to_frames(ms: u64, sample_rate: u32) -> u64 {
    ((u128::from(ms) * u128::from(sample_rate)) / 1_000) as u64
}

#[cfg(test)]
mod tests {
    use symphonia::core::codecs::audio::AudioCodecParameters;
    use symphonia::core::codecs::audio::well_known::CODEC_ID_OPUS;
    use symphonia::core::packet::PacketRef;
    use symphonia::core::units::{Duration as SymphoniaDuration, Timestamp};

    use super::*;

    /// Генерує валідний 16-бітний PCM WAV-контейнер у пам'яті:
    /// лівий канал — лінійна рампа `0.0 -> 0.9`, правий — `-0.5 -> +0.5`.
    fn build_ramp_wav_i16(sample_rate: u32, total_frames: usize) -> Vec<u8> {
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

        let denom = total_frames.max(1) as f32;
        for frame in 0..total_frames {
            let t = (frame as f32) / denom;
            let left = (t * 0.9 * f32::from(i16::MAX)) as i16;
            let right = ((t - 0.5) * f32::from(i16::MAX)) as i16;
            wav.extend_from_slice(&left.to_le_bytes());
            wav.extend_from_slice(&right.to_le_bytes());
        }
        wav
    }

    #[test]
    fn codec_registry_decodes_opus_packet_in_pure_rust() -> AudioResult<()> {
        let opus_head: [u8; 19] = [
            b'O', b'p', b'u', b's', b'H', b'e', b'a', b'd', 1, 2, 0x38, 0x01, 0x80, 0xBB, 0x00,
            0x00, 0x00, 0x00, 0,
        ];
        let mut params = AudioCodecParameters::new();
        params
            .for_codec(CODEC_ID_OPUS)
            .with_extra_data(Box::new(opus_head));

        let mut decoder = codec_registry()
            .make_audio_decoder(&params, &AudioDecoderOptions::default())
            .map_err(|err| AudioError::Decode(err.to_string()))?;

        let packet_bytes = [0xFC, 0xFF, 0xFE];
        let packet = PacketRef::new(
            0,
            Timestamp::from(0u32),
            SymphoniaDuration::from(960u64),
            &packet_bytes,
        );
        let decoded = decoder
            .decode_ref(&packet)
            .map_err(|err| AudioError::Decode(err.to_string()))?;
        assert_eq!(decoded.frames(), 960);
        Ok(())
    }

    #[test]
    fn decodes_in_memory_wav_to_interleaved_f32_pcm() -> AudioResult<()> {
        let sample_rate = 48_000;
        let total_frames = 24_000;
        let wav = build_ramp_wav_i16(sample_rate, total_frames);
        let mut decoder = SymphoniaDecoder::from_bytes(wav, &DecodeHint::from_extension("wav"))?;

        assert_eq!(decoder.info().sample_rate, sample_rate);
        assert_eq!(decoder.info().channels, 2);
        assert_eq!(decoder.info().duration_ms, Some(500));

        let mut decoded_samples = Vec::new();
        let mut total_decoded_frames = 0usize;
        while let Some(pkt) = decoder.next_packet()? {
            assert_eq!(pkt.samples.len(), pkt.frames * usize::from(pkt.channels));
            total_decoded_frames += pkt.frames;
            decoded_samples.extend_from_slice(&pkt.samples);
        }

        assert_eq!(total_decoded_frames, total_frames);
        assert_eq!(decoder.position_ms(), 500);
        assert!(decoded_samples[0].abs() < 1e-3);
        let last_left = decoded_samples[decoded_samples.len() - 2];
        assert!((last_left - 0.9).abs() < 1e-2);
        Ok(())
    }

    #[test]
    fn seek_moves_accurately_forward_and_backward_on_wav() -> AudioResult<()> {
        let sample_rate = 48_000;
        let total_frames = 48_000;
        let wav = build_ramp_wav_i16(sample_rate, total_frames);
        let mut decoder = SymphoniaDecoder::from_bytes(wav, &DecodeHint::from_extension("wav"))?;

        let landed = decoder.seek(500)?;
        assert_eq!(landed, 500);
        let mut buf = Vec::new();
        let frames = decoder.decode_next(&mut buf)?;
        assert!(frames.is_some_and(|n| n > 0));
        let left_at_500ms = buf[0];
        assert!((left_at_500ms - 0.45).abs() < 0.02);

        let landed_back = decoder.seek(100)?;
        assert_eq!(landed_back, 100);
        let frames_back = decoder.decode_next(&mut buf)?;
        assert!(frames_back.is_some_and(|n| n > 0));
        let left_at_100ms = buf[0];
        assert!((left_at_100ms - 0.09).abs() < 0.02);
        Ok(())
    }

    #[test]
    fn invalid_container_bytes_return_decode_error() {
        let result = SymphoniaDecoder::from_bytes(
            b"not a valid audio container".to_vec(),
            &DecodeHint::default(),
        );
        assert!(matches!(result, Err(AudioError::Decode(_))));
    }
}
