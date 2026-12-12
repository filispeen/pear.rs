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
use symphonia::core::units::{Time, TimeBase};
use symphonia_opus::OpusDecoder;
use tracing::{debug, warn};

use crate::error::{AudioError, AudioResult};

static CODEC_REGISTRY: OnceLock<CodecRegistry> = OnceLock::new();

/// Global Symphonia codec registry with 100% pure-Rust `OpusDecoder` and
/// standard decoders (AAC, MP3, FLAC, Vorbis, PCM).
#[must_use]
pub fn codec_registry() -> &'static CodecRegistry {
    CODEC_REGISTRY.get_or_init(|| {
        let mut codecs = CodecRegistry::new();
        symphonia::default::register_enabled_codecs(&mut codecs);
        codecs.register_audio_decoder_at_tier::<OpusDecoder>(Tier::Fallback);
        codecs
    })
}

fn map_symphonia_err(err: SymphoniaError, context: &str) -> AudioError {
    match err {
        SymphoniaError::IoError(io_err) => {
            let fallback_msg = io_err.to_string();
            if let Some(audio_err) = io_err
                .into_inner()
                .and_then(|inner| inner.downcast::<AudioError>().ok())
            {
                return match *audio_err {
                    AudioError::Cancelled => AudioError::Cancelled,
                    other @ AudioError::StreamFormatChanged { .. } => other,
                    other => format_decode_err(context, &other),
                };
            }
            format_decode_err(context, &fallback_msg)
        }
        other => format_decode_err(context, &other),
    }
}

fn format_decode_err(context: &str, err: &dyn std::fmt::Display) -> AudioError {
    if context.is_empty() {
        AudioError::Decode(err.to_string())
    } else {
        AudioError::Decode(format!("{context}: {err}"))
    }
}

/// Parameters of an opened audio track.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioStreamInfo {
    pub sample_rate: u32,
    pub channels: u16,
    pub duration_ms: Option<u64>,
    pub num_frames: Option<u64>,
    pub codec_name: String,
}

/// Container format hints to speed up Symphonia probing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DecodeHint {
    pub extension: Option<String>,
    pub mime_type: Option<String>,
}

impl DecodeHint {
    /// Creates a hint from a container extension (for example `"webm"`, `"m4a"`, `"wav"`).
    #[must_use]
    pub fn from_extension(ext: impl Into<String>) -> Self {
        Self {
            extension: Some(ext.into()),
            mime_type: None,
        }
    }

    /// Creates a hint from a MIME type (for example `"audio/webm"`, `"audio/mp4"`).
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

/// A single decoded interleaved `f32` PCM packet.
#[derive(Debug, Clone)]
pub struct DecodedPacket {
    /// Interleaved `f32` samples with length `frames * channels`.
    pub samples: Vec<f32>,
    pub sample_rate: u32,
    pub channels: u16,
    pub frames: usize,
    /// End position of the packet in milliseconds.
    pub position_ms: u64,
}

/// Audio stream decoder built on `symphonia 0.6` and `symphonia-opus`.
pub struct SymphoniaDecoder {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    track_id: u32,
    time_base: Option<TimeBase>,
    info: AudioStreamInfo,
    position_frames: u64,
    is_seekable: bool,
}

impl SymphoniaDecoder {
    /// Opens any [`MediaSource`] (such as [`crate::HttpRangeStream`]
    /// or a local file), selects the audio track, and initializes the decoder.
    pub fn open(source: Box<dyn MediaSource>, decode_hint: &DecodeHint) -> AudioResult<Self> {
        let is_seekable = source.is_seekable();
        let mss = MediaSourceStream::new(source, MediaSourceStreamOptions::default());
        let hint = decode_hint.to_symphonia_hint();
        let format = symphonia::default::get_probe()
            .probe(
                &hint,
                mss,
                FormatOptions::default(),
                MetadataOptions::default(),
            )
            .map_err(|err| map_symphonia_err(err, "failed to probe container"))?;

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
        let time_base = track.time_base;
        let num_frames = track.num_frames;
        let audio_params = track
            .codec_params
            .as_ref()
            .and_then(|p| p.audio())
            .ok_or(AudioError::NoAudioTrack)?
            .clone();

        let decoder = codec_registry()
            .make_audio_decoder(&audio_params, &AudioDecoderOptions::default())
            .map_err(|err| map_symphonia_err(err, "failed to create decoder"))?;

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
        debug!(?info, track_id, "opened Symphonia audio decoder");

        Ok(Self {
            format,
            decoder,
            track_id,
            time_base,
            info,
            position_frames: 0,
            is_seekable,
        })
    }

    /// Convenience constructor for decoding an audio container from an in-memory buffer.
    pub fn from_bytes(bytes: Vec<u8>, decode_hint: &DecodeHint) -> AudioResult<Self> {
        Self::open(Box::new(Cursor::new(bytes)), decode_hint)
    }

    /// Returns metadata for the opened audio track.
    #[must_use]
    pub const fn info(&self) -> &AudioStreamInfo {
        &self.info
    }

    /// Returns `true` if the underlying media source supports seeking.
    #[must_use]
    pub const fn is_seekable(&self) -> bool {
        self.is_seekable
    }

    /// Current decoder position in milliseconds.
    #[must_use]
    pub fn position_ms(&self) -> u64 {
        frames_to_ms(self.position_frames, self.info.sample_rate)
    }

    /// Decodes the next audio packet into `out` as interleaved `f32` PCM.
    ///
    /// Returns `Ok(Some(frames))` or `Ok(None)` upon reaching end of stream (EOF).
    /// Clears `out` before writing while retaining its allocated capacity.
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
                Err(err) => return Err(map_symphonia_err(err, "")),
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
                    warn!("skipped corrupted audio packet: {msg}");
                }
                Err(SymphoniaError::ResetRequired) => {
                    self.decoder.reset();
                }
                Err(SymphoniaError::IoError(err)) if err.kind() == io::ErrorKind::UnexpectedEof => {
                    return Ok(None);
                }
                Err(err) => return Err(map_symphonia_err(err, "")),
            }
        }
    }

    /// Decodes the next packet and returns it as an owned [`DecodedPacket`].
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

    /// Seeks accurately to `position_ms` and resets internal decoder state.
    pub fn seek(&mut self, position_ms: u64) -> AudioResult<u64> {
        let clamped_ms = self
            .info
            .duration_ms
            .map_or(position_ms, |dur| position_ms.min(dur));
        let target = Time::try_from_nanos_u128(u128::from(clamped_ms) * 1_000_000).ok_or_else(
            || AudioError::Decode(format!("seek position {clamped_ms} ms exceeds Time bounds")),
        )?;
        let seeked = self
            .format
            .seek(
                SeekMode::Accurate,
                SeekTo::Time {
                    time: target,
                    track_id: Some(self.track_id),
                },
            )
            .map_err(|err| map_symphonia_err(err, &format!("failed to seek to {clamped_ms} ms")))?;

        self.decoder.reset();
        let sr = self.info.sample_rate;
        self.position_frames = self
            .time_base
            .and_then(|tb| tb.calc_time(seeked.actual_ts))
            .map_or_else(
                || ms_to_frames(clamped_ms, sr),
                |time| {
                    let secs = (time.as_secs_f64()).max(0.0);
                    (secs * f64::from(sr)).round() as u64
                },
            );
        let landed_ms = self.position_ms();
        debug!(position_ms = landed_ms, "seeked audio decoder");
        Ok(landed_ms)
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
    use std::io::{Read, Seek, SeekFrom};

    use symphonia::core::codecs::audio::AudioCodecParameters;
    use symphonia::core::codecs::audio::well_known::CODEC_ID_OPUS;
    use symphonia::core::packet::PacketRef;
    use symphonia::core::units::{Duration as SymphoniaDuration, Timestamp};

    use crate::stream::ResolvedStreamUrl;

    use super::*;

    /// Generates a valid 16-bit PCM WAV container in memory:
    /// left channel is a linear ramp `0.0..0.9`, right channel is `-0.5..+0.5`.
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

    struct FailAfterHeaderSource {
        header: Vec<u8>,
        pos: usize,
        kind: fn() -> AudioError,
    }

    impl Read for FailAfterHeaderSource {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.pos < self.header.len() {
                let avail = &self.header[self.pos..];
                let n = avail.len().min(buf.len());
                buf[..n].copy_from_slice(&avail[..n]);
                self.pos += n;
                return Ok(n);
            }
            Err(io::Error::other((self.kind)()))
        }
    }

    impl Seek for FailAfterHeaderSource {
        fn seek(&mut self, _pos: SeekFrom) -> io::Result<u64> {
            Err(io::Error::other((self.kind)()))
        }
    }

    impl MediaSource for FailAfterHeaderSource {
        fn is_seekable(&self) -> bool {
            false
        }

        fn byte_len(&self) -> Option<u64> {
            None
        }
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
        assert!((460..=500).contains(&landed), "unexpected landed seek position: {landed}");
        assert_eq!(decoder.position_ms(), landed);
        let mut buf = Vec::new();
        let frames = decoder.decode_next(&mut buf)?;
        assert!(frames.is_some_and(|n| n > 0));
        let left_at_500ms = buf[0];
        assert!((left_at_500ms - 0.45).abs() < 0.03);

        let landed_back = decoder.seek(100)?;
        assert!((70..=100).contains(&landed_back), "unexpected landed back seek position: {landed_back}");
        assert_eq!(decoder.position_ms(), landed_back);
        let frames_back = decoder.decode_next(&mut buf)?;
        assert!(frames_back.is_some_and(|n| n > 0));
        let left_at_100ms = buf[0];
        assert!((left_at_100ms - 0.09).abs() < 0.03);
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

    #[test]
    fn map_symphonia_err_downcasts_cancelled_and_format_changed() {
        let cancelled = map_symphonia_err(
            SymphoniaError::IoError(io::Error::other(AudioError::Cancelled)),
            "probe",
        );
        assert!(matches!(cancelled, AudioError::Cancelled));

        let format_changed = map_symphonia_err(
            SymphoniaError::IoError(io::Error::other(AudioError::StreamFormatChanged {
                old_mime: Some("audio/webm".to_owned()),
                fresh: Box::new(ResolvedStreamUrl::new("https://example.invalid/fresh")),
            })),
            "decode",
        );
        assert!(matches!(
            format_changed,
            AudioError::StreamFormatChanged {
                old_mime: Some(ref old),
                ref fresh,
            } if old == "audio/webm" && fresh.url == "https://example.invalid/fresh"
        ));

        let wav = build_ramp_wav_i16(48_000, 48_000);
        let header = wav[..44].to_vec();

        let mut dec_cancelled = SymphoniaDecoder::open(
            Box::new(FailAfterHeaderSource {
                header: header.clone(),
                pos: 0,
                kind: || AudioError::Cancelled,
            }),
            &DecodeHint::from_extension("wav"),
        )
        .ok();
        let mut out = Vec::new();
        let res_cancelled = match dec_cancelled.as_mut() {
            Some(d) => d.decode_next(&mut out),
            None => Err(AudioError::Decode("unexpected open failure".to_owned())),
        };
        assert!(matches!(res_cancelled, Err(AudioError::Cancelled)));

        let mut dec_changed = SymphoniaDecoder::open(
            Box::new(FailAfterHeaderSource {
                header,
                pos: 0,
                kind: || AudioError::StreamFormatChanged {
                    old_mime: Some("audio/webm".to_owned()),
                    fresh: Box::new(ResolvedStreamUrl::new("https://example.invalid/new")),
                },
            }),
            &DecodeHint::from_extension("wav"),
        )
        .ok();
        let res_changed = match dec_changed.as_mut() {
            Some(d) => d.decode_next(&mut out),
            None => Err(AudioError::Decode("unexpected open failure".to_owned())),
        };
        assert!(matches!(
            res_changed,
            Err(AudioError::StreamFormatChanged { .. })
        ));
    }

    #[test]
    fn http_range_stream_format_change_propagates_through_symphonia_decoder() -> AudioResult<()> {
        use std::io::Write;
        use std::net::TcpListener;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use std::thread;
        use std::time::Duration;

        use pear_core::TrackId;
        use reqwest::Client;

        use crate::stream::{
            HttpRangeStream, ResolveUrlFuture, StreamConfig, StreamUrlResolver,
        };

        let chunk_size = 4096usize;
        let wav = build_ramp_wav_i16(48_000, 4_800); // 44 + 19_200 = 19_244 bytes (> 4 chunks of 4 KiB)
        let wav_srv = wav.clone();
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
                        while !req_buf.windows(4).any(|w| w == b"\r\n\r\n") {
                            match conn.read(&mut tmp) {
                                Ok(0) | Err(_) => break,
                                Ok(n) => req_buf.extend_from_slice(&tmp[..n]),
                            }
                        }
                        let req_text = String::from_utf8_lossy(&req_buf);
                        let is_first_chunk = req_text
                            .lines()
                            .any(|line| line.to_ascii_lowercase().starts_with("range: bytes=0-"));
                        let n = req_count_srv.fetch_add(1, Ordering::AcqRel);
                        if n == 0 || is_first_chunk {
                            let end = (chunk_size - 1).min(wav_srv.len().saturating_sub(1));
                            let slice = &wav_srv[0..=end];
                            let header = format!(
                                "HTTP/1.1 206 Partial Content\r\nContent-Type: audio/wav\r\nContent-Range: bytes 0-{end}/*\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                slice.len()
                            );
                            let _ = conn.write_all(header.as_bytes());
                            let _ = conn.write_all(slice);
                        } else {
                            let resp = "HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                            let _ = conn.write_all(resp.as_bytes());
                        }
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

        struct FormatChangeResolver {
            fresh_url: String,
        }
        impl StreamUrlResolver for FormatChangeResolver {
            fn resolve_stream_url<'a>(&'a self, _track_id: &'a TrackId) -> ResolveUrlFuture<'a> {
                let url = self.fresh_url.clone();
                Box::pin(async move {
                    Ok(ResolvedStreamUrl {
                        url,
                        content_length: None,
                        mime_type: Some("audio/mp4; codecs=\"mp4a.40.2\"".to_owned()),
                        sabr: None,
                    })
                })
            }
        }

        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()?;
        let client = Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()
            .map_err(|e| AudioError::Network(e.to_string()))?;

        let stream = HttpRangeStream::open(
            TrackId::new("e2e-format-change"),
            ResolvedStreamUrl {
                url: format!("http://{addr}/track.wav"),
                content_length: None,
                mime_type: Some("audio/wav".to_owned()),
                sabr: None,
            },
            client,
            rt.handle().clone(),
            StreamConfig {
                chunk_size,
                min_fetch_chunks: 1,
                max_fetch_chunks: 1,
                ..StreamConfig::default()
            },
            Some(Arc::new(FormatChangeResolver {
                fresh_url: format!("http://{addr}/fresh.m4a"),
            })),
        )?;

        let mut decoder =
            SymphoniaDecoder::open(Box::new(stream), &DecodeHint::from_mime_type("audio/wav"))?;
        let mut out = Vec::new();
        let mut observed: Option<AudioError> = None;
        for _ in 0..256 {
            match decoder.decode_next(&mut out) {
                Ok(Some(_)) => continue,
                Ok(None) => break,
                Err(err) => {
                    observed = Some(err);
                    break;
                }
            }
        }

        stop.store(true, Ordering::Release);
        let _ = srv.join();

        assert!(matches!(
            observed,
            Some(AudioError::StreamFormatChanged {
                old_mime: Some(ref old),
                ref fresh,
            }) if old == "audio/wav"
                && fresh.mime_type.as_deref() == Some("audio/mp4; codecs=\"mp4a.40.2\"")
        ));
        Ok(())
    }
}
