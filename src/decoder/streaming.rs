use symphonia::core::audio::Channels;
use symphonia::core::codecs::audio::well_known::{CODEC_ID_MP3, CODEC_ID_VORBIS};
use symphonia::core::codecs::audio::{AudioCodecId, AudioDecoder, AudioDecoderOptions};
use symphonia::core::codecs::CodecParameters;
use symphonia::core::formats::{FormatOptions, FormatReader, TrackType};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::units::{Time, TimeBase, Timestamp};

use super::channel_layout::layout_from_codec;
use super::error::{DecodeCancelToken, DecoderError};
use super::metadata::{extract_metadata, AudioInfo};
use super::source::{
    bytes_to_mib, configured_decode_memory_limit, HttpCredentials, MediaLocation, OpenedMediaSource,
};

/// Streaming audio decoder using Symphonia.
///
/// ## Seek contract
///
/// [`StreamingDecoder::seek`] uses Symphonia's `SeekMode::Coarse` only; a
/// sample-exact (`Accurate`) mode is intentionally not exposed. Coarse seeking
/// lands on a packet/frame boundary at or before the requested time, so the
/// post-seek position has bounded inaccuracy. Callers must treat the realized
/// position as "within roughly one packet of the target" rather than
/// sample-exact (see [`StreamingDecoder::SEEK_COARSE_TOLERANCE_FRAMES`]).
///
/// Gapless trimming has exactly one owner per codec. Symphonia owns MP3 and
/// Vorbis packet trim/reset behavior; codecs that do not consume its gapless
/// option retain the crate's Track-level delay/padding fallback.
pub struct StreamingDecoder {
    format_reader: Box<dyn FormatReader + 'static>,
    decoder: Box<dyn AudioDecoder>,
    track_id: u32,
    track_time_base: Option<TimeBase>,
    track_start_ts: Timestamp,
    /// Observed track metadata. Private because the decoder also trusts these
    /// fields for staging geometry, gapless counters, allocation, seek math,
    /// and position; see [`StreamingDecoder::info`].
    info: AudioInfo,
    sample_buf: Option<Vec<f64>>,
    raw_total_frames: Option<u64>,
    gapless_owner: GaplessOwner,
    samples_output: u64,
    presentation_frames: u64,
    frame_range: Option<DecoderFrameRange>,
    finished: bool,
    /// True only while the decoder is positioned at the true start of the
    /// stream and the leading `encoder_delay` has not yet been consumed. Set
    /// to `false` once start-delay trimming completes, and crucially is *not*
    /// re-armed by [`StreamingDecoder::seek`] — encoder-delay compensation must
    /// apply at true stream start only, never after an arbitrary seek.
    at_stream_start: bool,
    cancel_token: Option<DecodeCancelToken>,
}

const DEFAULT_MAX_DECODED_PACKET_FRAMES: u64 = 65_536;
const DECODED_SAMPLE_BYTES: usize = std::mem::size_of::<f64>();

fn required_sample_rate(sample_rate: Option<u32>) -> Result<u32, DecoderError> {
    sample_rate
        .filter(|rate| *rate > 0)
        .ok_or_else(|| DecoderError::Probe("audio track has no valid sample rate".to_string()))
}

fn required_channel_count(channels: Option<&Channels>) -> Result<usize, DecoderError> {
    channels
        .map(Channels::count)
        .filter(|count| *count > 0)
        .ok_or_else(|| DecoderError::Probe("audio track has no valid channel count".to_string()))
}

#[derive(Clone, Copy)]
struct DecoderFrameRange {
    start: u64,
    end: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DecodedBufferSizePlan {
    samples: usize,
    bytes: usize,
}

impl DecodedBufferSizePlan {
    fn from_frames(frames: u64, channels: usize) -> Result<Self, DecoderError> {
        let frames = usize::try_from(frames).map_err(|_| decoded_buffer_size_overflow())?;
        let samples = frames
            .checked_mul(channels)
            .ok_or_else(decoded_buffer_size_overflow)?;
        Self::from_samples(samples)
    }

    fn from_samples(samples: usize) -> Result<Self, DecoderError> {
        let bytes = samples
            .checked_mul(DECODED_SAMPLE_BYTES)
            .ok_or_else(decoded_buffer_size_overflow)?;
        Ok(Self { samples, bytes })
    }

    fn after_append(current_samples: usize, incoming_samples: usize) -> Result<Self, DecoderError> {
        let samples = current_samples
            .checked_add(incoming_samples)
            .ok_or_else(decoded_buffer_size_overflow)?;
        Self::from_samples(samples)
    }
}

fn decoded_buffer_size_overflow() -> DecoderError {
    DecoderError::Decoder("decoded buffer size overflow".to_string())
}

fn reserve_decoded_samples(samples: &mut Vec<f64>, additional: usize) -> Result<(), DecoderError> {
    samples.try_reserve_exact(additional).map_err(|error| {
        DecoderError::Decoder(format!(
            "failed to reserve decoded buffer capacity: {error}"
        ))
    })
}

fn append_decoded_samples_within_budget(
    destination: &mut Vec<f64>,
    incoming: &[f64],
    max_memory_mb: usize,
    max_memory_bytes: usize,
) -> Result<(), DecoderError> {
    let next_size = DecodedBufferSizePlan::after_append(destination.len(), incoming.len())?;
    if next_size.bytes > max_memory_bytes {
        return Err(DecoderError::Decoder(format!(
            "Memory limit exceeded during decode: {} MB (limit: {} MB). \
             File may be corrupted or extremely long.",
            bytes_to_mib(next_size.bytes),
            max_memory_mb
        )));
    }

    reserve_decoded_samples(destination, incoming.len())?;
    destination.extend_from_slice(incoming);
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GaplessOwner {
    NativeDecoder,
    TrackFallback,
}

impl GaplessOwner {
    fn for_codec(codec: AudioCodecId) -> Self {
        // Symphonia 0.6 currently reads AudioDecoderOptions::gapless only in
        // the MPEG Layer III and Vorbis decoders. Keep this as an allowlist so
        // an upstream codec that ignores the option cannot silently disable
        // the Track-level fallback.
        if matches!(codec, CODEC_ID_MP3 | CODEC_ID_VORBIS) {
            Self::NativeDecoder
        } else {
            Self::TrackFallback
        }
    }

    fn uses_native_decoder(self) -> bool {
        self == Self::NativeDecoder
    }

    fn uses_track_fallback(self) -> bool {
        self == Self::TrackFallback
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::NativeDecoder => "native-decoder",
            Self::TrackFallback => "track-fallback",
        }
    }
}

/// Probed streaming source awaiting fixed decoder-staging allocation.
pub struct StreamingDecoderBuilder {
    format_reader: Box<dyn FormatReader + 'static>,
    track_id: u32,
    track_time_base: Option<TimeBase>,
    track_start_ts: Timestamp,
    /// Observed track metadata. Private for the same reason as
    /// [`StreamingDecoder::info`]; read it through [`Self::info`].
    info: AudioInfo,
    source_total_frames: Option<u64>,
    raw_total_frames: Option<u64>,
    gapless_owner: GaplessOwner,
    frame_range: Option<DecoderFrameRange>,
    staging_frames: u64,
    cancel_token: Option<DecodeCancelToken>,
}

impl StreamingDecoderBuilder {
    /// Observed track metadata for the probed source.
    pub fn info(&self) -> &AudioInfo {
        &self.info
    }

    #[cfg(test)]
    pub(crate) fn clear_total_frames_for_test(&mut self) {
        self.info.total_frames = None;
        self.source_total_frames = None;
    }

    /// Restrict decoded presentation PCM to the half-open source-frame range
    /// `[start_frame, end_frame)`. Frames are counted after codec gapless trim.
    ///
    /// A range requires a known source frame count so its bounds and reported
    /// duration are exact. The decoder still seeks and decodes on its worker
    /// thread, not in an audio callback. A later call on the returned builder
    /// replaces this range and validates against the original source length.
    pub fn with_frame_range(
        mut self,
        start_frame: u64,
        end_frame: u64,
    ) -> Result<Self, DecoderError> {
        if start_frame >= end_frame {
            return Err(DecoderError::Decoder(
                "frame range must have positive length".to_string(),
            ));
        }
        let total_frames = self.source_total_frames.ok_or_else(|| {
            DecoderError::Decoder("frame range requires a known source frame count".to_string())
        })?;
        if end_frame > total_frames {
            return Err(DecoderError::Decoder(
                "frame range extends past the decoded source".to_string(),
            ));
        }

        let frames = end_frame - start_frame;
        self.info.total_frames = Some(frames);
        self.info.duration_secs = Some(frames as f64 / f64::from(self.info.sample_rate));
        self.frame_range = Some(DecoderFrameRange {
            start: start_frame,
            end: end_frame,
        });
        Ok(self)
    }

    /// Exact fixed interleaved `f64` staging payload allocated by [`Self::build`].
    pub fn staging_buffer_bytes(&self) -> Result<usize, DecoderError> {
        usize::try_from(self.staging_frames)
            .ok()
            .and_then(|frames| frames.checked_mul(self.info.channels))
            .and_then(|samples| samples.checked_mul(std::mem::size_of::<f64>()))
            .ok_or_else(|| DecoderError::Decoder("decoder staging size overflow".to_string()))
    }

    /// Construct the decoder from the probed track and codec parameters.
    ///
    /// Rejects a cancelled [`DecodeCancelToken`], a missing audio track, or
    /// unresolvable codec parameters before allocating decode buffers.
    pub fn build(self) -> Result<StreamingDecoder, DecoderError> {
        if self
            .cancel_token
            .as_ref()
            .is_some_and(DecodeCancelToken::is_cancelled)
        {
            return Err(DecoderError::Canceled);
        }
        let track = self
            .format_reader
            .tracks()
            .iter()
            .find(|track| track.id == self.track_id)
            .ok_or(DecoderError::NoAudioTrack)?;
        let codec_params = track
            .codec_params
            .as_ref()
            .and_then(CodecParameters::audio)
            .ok_or(DecoderError::NoAudioTrack)?;
        let decoder_options =
            AudioDecoderOptions::default().gapless(self.gapless_owner.uses_native_decoder());
        let decoder = symphonia::default::get_codecs()
            .make_audio_decoder(codec_params, &decoder_options)
            .map_err(|error| DecoderError::Decoder(error.to_string()))?;
        let staging_samples = usize::try_from(self.staging_frames)
            .ok()
            .and_then(|frames| frames.checked_mul(self.info.channels))
            .ok_or_else(|| DecoderError::Decoder("decoder staging size overflow".to_string()))?;
        let sample_buf = vec![0.0; staging_samples];

        let mut decoder = StreamingDecoder {
            format_reader: self.format_reader,
            decoder,
            track_id: self.track_id,
            track_time_base: self.track_time_base,
            track_start_ts: self.track_start_ts,
            info: self.info,
            sample_buf: Some(sample_buf),
            raw_total_frames: self.raw_total_frames,
            gapless_owner: self.gapless_owner,
            samples_output: 0,
            presentation_frames: 0,
            frame_range: self.frame_range,
            finished: false,
            at_stream_start: self.gapless_owner.uses_track_fallback(),
            cancel_token: self.cancel_token,
        };
        if let Some(range) = decoder.frame_range {
            if range.start != 0 {
                decoder.seek(0.0)?;
            }
        }
        Ok(decoder)
    }
}

impl StreamingDecoder {
    /// Observed track metadata: format geometry, duration, gapless counters,
    /// and tags.
    ///
    /// Read-only by design. The decoder trusts these same fields for staging
    /// geometry, gapless trimming, buffer sizing, seek arithmetic, and reported
    /// position, so a caller-supplied edit would be an unvalidated control
    /// channel into decode state rather than an observation.
    pub fn info(&self) -> &AudioInfo {
        &self.info
    }

    /// Inject synthetic gapless counters for tests.
    ///
    /// WAV fixtures carry no encoder delay or end padding, so the trimming
    /// tests have to supply them. This exists instead of a public mutable
    /// `info` field: it names exactly the two fields a test may override,
    /// keeps every other field observation-only, and cannot be reached from
    /// outside the crate.
    #[cfg(test)]
    pub(crate) fn set_gapless_counters_for_test(&mut self, encoder_delay: u32, end_padding: u32) {
        self.info.encoder_delay = encoder_delay;
        self.info.end_padding = end_padding;
    }

    /// Open a media location and return a probed [`StreamingDecoder`].
    pub fn open(location: MediaLocation) -> Result<Self, DecoderError> {
        Self::open_with_credentials(location, None)
    }

    /// Open a media location with optional HTTP Basic credentials.
    pub fn open_with_credentials(
        location: MediaLocation,
        credentials: Option<&HttpCredentials>,
    ) -> Result<Self, DecoderError> {
        Self::open_with_credentials_and_cancel(location, credentials, None)
    }

    /// Open a media location with credentials and a cooperative cancel token.
    ///
    /// The token is checked before transport work; a cancelled token produces
    /// [`DecoderError::Canceled`].
    pub fn open_with_credentials_and_cancel(
        location: MediaLocation,
        credentials: Option<&HttpCredentials>,
        cancel_token: Option<DecodeCancelToken>,
    ) -> Result<Self, DecoderError> {
        let source = OpenedMediaSource::open_with_credentials_and_cancel(
            location,
            credentials,
            cancel_token.clone(),
        )?;
        Self::from_opened_source(source, cancel_token)
    }

    /// Probe and construct a decoder from an already-opened source.
    ///
    /// This preserves transport/source identity across player-owned lifecycle
    /// transitions and avoids reopening by path after a source factory succeeds.
    pub fn from_opened_source(
        source: OpenedMediaSource,
        cancel_token: Option<DecodeCancelToken>,
    ) -> Result<Self, DecoderError> {
        Self::probe_opened_source(source, cancel_token)?.build()
    }

    /// Probe an already-opened source and expose the configurable builder.
    ///
    /// The builder can change staging geometry before [`StreamingDecoderBuilder::build`]; probe
    /// failures and cancelled tokens surface as typed errors here.
    pub fn probe_opened_source(
        source: OpenedMediaSource,
        cancel_token: Option<DecodeCancelToken>,
    ) -> Result<StreamingDecoderBuilder, DecoderError> {
        if cancel_token
            .as_ref()
            .is_some_and(DecodeCancelToken::is_cancelled)
        {
            return Err(DecoderError::Canceled);
        }

        let OpenedMediaSource { stream, hint } = source;

        let format_opts = FormatOptions::default();
        let metadata_opts = MetadataOptions::default();
        let mut format_reader = symphonia::default::get_probe()
            .probe(&hint, stream, format_opts, metadata_opts)
            .map_err(map_probe_error)?;

        let metadata = extract_metadata(&mut *format_reader);

        let track = format_reader
            .default_track(TrackType::Audio)
            .ok_or(DecoderError::NoAudioTrack)?;

        let track_id = track.id;
        let track_time_base = track.time_base;
        let track_start_ts = track.start_ts;
        let codec_params = track
            .codec_params
            .as_ref()
            .and_then(CodecParameters::audio)
            .ok_or(DecoderError::NoAudioTrack)?;
        let gapless_owner = GaplessOwner::for_codec(codec_params.codec);
        let sample_rate = required_sample_rate(codec_params.sample_rate)?;
        let channels = required_channel_count(codec_params.channels.as_ref())?;
        let channel_layout = layout_from_codec(codec_params.channels.as_ref(), channels);
        let bits_per_sample = codec_params.bits_per_sample;
        let total_frames = track.num_frames;
        let duration_secs = track
            .duration
            .and_then(|duration| {
                track.time_base.and_then(|time_base| {
                    Timestamp::try_from(duration.get())
                        .ok()
                        .and_then(|timestamp| time_base.calc_time(timestamp))
                })
            })
            .map(|time| time.as_secs_f64())
            .or_else(|| total_frames.map(|frames| frames as f64 / sample_rate as f64));
        let encoder_delay = track.delay.unwrap_or(0);
        let end_padding = track.padding.unwrap_or(0);
        // Raw stream length = valid frames plus both trim regions. This
        // matches demuxers that report `num_frames` as valid presentation
        // frames (Symphonia's CAF variable-packet path reports
        // `pakt.valid_frames`). Known gap: the CAF fixed-packet path derives
        // `num_frames` from the data size, which already includes the trim
        // regions, so a primed *uncompressed* CAF overcounts here and its end
        // padding is under-trimmed; compressed CAF (AAC/ALAC) always uses the
        // variable path and is exact.
        let raw_total_frames = total_frames.map(|frames| {
            frames
                .saturating_add(u64::from(encoder_delay))
                .saturating_add(u64::from(end_padding))
        });

        if encoder_delay > 0 || end_padding > 0 {
            log::debug!(
                "Codec delay compensation: owner={}, delay={}, padding={} samples",
                gapless_owner.as_str(),
                encoder_delay,
                end_padding
            );
        }

        let info = AudioInfo {
            sample_rate,
            channels,
            channel_layout,
            bits_per_sample,
            total_frames,
            duration_secs,
            encoder_delay,
            end_padding,
            metadata,
        };

        let staging_frames = codec_params
            .max_frames_per_packet
            .filter(|frames| *frames > 0)
            .or(codec_params.frames_per_block.filter(|frames| *frames > 0))
            .unwrap_or(DEFAULT_MAX_DECODED_PACKET_FRAMES);

        log::info!(
            "Opened audio source: {} Hz, {} ch, {:?}s",
            sample_rate,
            channels,
            duration_secs
        );

        Ok(StreamingDecoderBuilder {
            format_reader,
            track_id,
            track_time_base,
            track_start_ts,
            info,
            source_total_frames: total_frames,
            raw_total_frames,
            gapless_owner,
            frame_range: None,
            staging_frames,
            cancel_token,
        })
    }

    /// Documented post-seek position tolerance, in frames.
    ///
    /// [`StreamingDecoder::seek`] is `SeekMode::Coarse`, which lands at or
    /// before the requested time on a packet boundary. The realized first-frame
    /// position after a seek may therefore differ from the exact target by up
    /// to (roughly) one packet. Tests assert the realized position falls within
    /// this many frames of the requested target rather than claiming
    /// sample-exact seeking. The value is generous enough to cover the largest
    /// common packet sizes (e.g. AAC 1024, MP3 1152) plus codec priming.
    pub const SEEK_COARSE_TOLERANCE_FRAMES: u64 = 4_096;

    /// Live staging capacity of the interleaved `f64` sample buffer.
    pub fn staging_buffer_bytes(&self) -> usize {
        self.sample_buf
            .as_ref()
            .map_or(0, |buffer| buffer.capacity() * std::mem::size_of::<f64>())
    }

    fn decode_next_span(&mut self) -> Result<Option<(usize, usize)>, DecoderError> {
        if self.finished {
            return Ok(None);
        }
        if self
            .cancel_token
            .as_ref()
            .is_some_and(DecodeCancelToken::is_cancelled)
        {
            return Err(DecoderError::Canceled);
        }

        loop {
            if self
                .cancel_token
                .as_ref()
                .is_some_and(DecodeCancelToken::is_cancelled)
            {
                return Err(DecoderError::Canceled);
            }
            let packet = match self.format_reader.next_packet() {
                Ok(Some(packet)) => packet,
                Ok(None) => {
                    self.finished = true;
                    return Ok(None);
                }
                Err(symphonia::core::errors::Error::ResetRequired) => {
                    return Err(DecoderError::Decoder(
                        "format reader reset required after track change".to_string(),
                    ));
                }
                Err(e) => return Err(DecoderError::Decoder(e.to_string())),
            };

            if packet.track_id != self.track_id {
                continue;
            }

            let decoded = match self.decoder.decode(&packet) {
                Ok(d) => d,
                Err(symphonia::core::errors::Error::DecodeError(_)) => continue,
                Err(e) => return Err(DecoderError::Decoder(e.to_string())),
            };

            let duration = decoded.frames();
            let decoded_channels = decoded.num_planes();
            if decoded_channels != self.info.channels {
                return Err(DecoderError::Decoder(format!(
                    "decoded channel count changed from {} to {}",
                    self.info.channels, decoded_channels
                )));
            }
            let Some(sample_buf) = self.sample_buf.as_mut() else {
                return Err(DecoderError::Decoder(
                    "Failed to allocate decoder sample buffer".to_string(),
                ));
            };
            let required_samples = duration.saturating_mul(decoded_channels);
            if required_samples == 0 {
                // Stateful native gapless decoders may intentionally discard
                // a preroll/reset packet. Do not expose an empty Some(&[]) to
                // callers; continue until audio or EOF is available.
                continue;
            }
            if required_samples > sample_buf.capacity() {
                return Err(DecoderError::Decoder(format!(
                    "decoded packet exceeds fixed staging capacity: required {} samples, reserved {}",
                    required_samples,
                    sample_buf.capacity()
                )));
            }
            decoded.copy_to_slice_interleaved(&mut sample_buf[..required_samples]);

            let channels = self.info.channels;
            let mut start = 0;
            let mut end = required_samples;

            // Encoder-delay trimming applies ONLY at the true start of the
            // stream. `at_stream_start` is cleared once the leading delay is
            // fully consumed and is never re-armed by `seek()`, so a seek to a
            // non-zero position does not re-trim `encoder_delay` from the
            // post-seek stream.
            if self.gapless_owner.uses_track_fallback() && self.at_stream_start {
                let delay_frames = self.info.encoder_delay as u64;
                let delay_samples = delay_frames * channels as u64;
                if self.samples_output < delay_samples {
                    let skip = (delay_samples - self.samples_output).min(end as u64) as usize;
                    start += skip;
                    self.samples_output += skip as u64;
                    if start == end {
                        continue;
                    }
                }
                // Either there was no delay or it has now been fully skipped;
                // real audio samples are about to be emitted, so we have left
                // the start-of-stream region.
                self.at_stream_start = false;
            }

            if self.gapless_owner.uses_track_fallback() {
                let total_frames = self.raw_total_frames.unwrap_or(u64::MAX);
                let padding_frames = self.info.end_padding as u64;
                let effective_total = total_frames.saturating_sub(padding_frames);
                let current_frame = self.samples_output / channels as u64;
                let frames_in_chunk = (end - start) / channels;

                if current_frame + frames_in_chunk as u64 > effective_total {
                    let frames_to_keep = effective_total.saturating_sub(current_frame) as usize;
                    if frames_to_keep == 0 {
                        self.finished = true;
                        return Ok(None);
                    }
                    end = start + frames_to_keep * channels;
                }
            }

            let packet_frames = ((end - start) / channels) as u64;
            self.samples_output += packet_frames * channels as u64;

            let packet_start = self.presentation_frames;
            self.presentation_frames = self.presentation_frames.saturating_add(packet_frames);
            if let Some(range) = self.frame_range {
                let keep_start = packet_start.max(range.start);
                let keep_end = self.presentation_frames.min(range.end);
                if keep_start >= keep_end {
                    if packet_start >= range.end {
                        self.finished = true;
                        return Ok(None);
                    }
                    continue;
                }

                start += ((keep_start - packet_start) as usize) * channels;
                end = start + ((keep_end - keep_start) as usize) * channels;
                if keep_end == range.end {
                    self.finished = true;
                }
            }
            return Ok(Some((start, end)));
        }
    }

    /// Decode the next packet and borrow the decoder-owned interleaved output.
    ///
    /// The returned slice remains valid until the next mutable decoder call.
    /// Callers that immediately copy into final storage avoid an intermediate
    /// caller-owned staging allocation. Container/codec packet handling can
    /// still allocate and perform I/O; call this on a decode worker, not an
    /// audio callback.
    pub fn decode_next_borrowed(&mut self) -> Result<Option<&[f64]>, DecoderError> {
        let Some((start, end)) = self.decode_next_span()? else {
            return Ok(None);
        };
        let sample_buf = self.sample_buf.as_ref().ok_or_else(|| {
            DecoderError::Decoder("Decoded packet did not retain sample storage".to_string())
        })?;
        Ok(Some(&sample_buf[start..end]))
    }

    /// Decode the next packet's samples, appending into `out`.
    ///
    /// Returns the number of samples appended, or `None` at end of stream.
    /// Consume and clear `out` between packets to reuse its capacity without
    /// retaining the entire stream. This method does not clear it for you.
    pub fn decode_next_into(&mut self, out: &mut Vec<f64>) -> Result<Option<usize>, DecoderError> {
        let Some(samples) = self.decode_next_borrowed()? else {
            return Ok(None);
        };
        let appended = samples.len();
        out.extend_from_slice(samples);
        Ok(Some(appended))
    }

    /// Decode the next packet's samples into a fresh `Vec<f64>`.
    ///
    /// Returns `None` at end of stream. Owns the output allocation, unlike
    /// [`Self::decode_next_into`].
    pub fn decode_next(&mut self) -> Result<Option<Vec<f64>>, DecoderError> {
        let mut samples = Vec::new();
        match self.decode_next_into(&mut samples)? {
            Some(_) => Ok(Some(samples)),
            None => Ok(None),
        }
    }

    /// Decode the full stream into memory, bounded by the configured budget.
    ///
    /// Plans the decoded-buffer size from container metadata and rejects a
    /// file whose estimate exceeds `DECODE_MAX_MEMORY_MB` before decoding.
    pub fn decode_all(&mut self) -> Result<Vec<f64>, DecoderError> {
        let (max_memory_mb, max_memory_bytes) = configured_decode_memory_limit();

        let planned_frames = if self.frame_range.is_some() {
            self.info.total_frames
        } else {
            self.raw_total_frames
        };
        let initial_size = if let Some(total_frames) = planned_frames {
            let size = DecodedBufferSizePlan::from_frames(total_frames, self.info.channels)?;
            if size.bytes > max_memory_bytes {
                return Err(DecoderError::Decoder(format!(
                    "File too large to decode into memory: estimated {} MB (limit: {} MB). \
                     Use streaming mode instead or increase DECODE_MAX_MEMORY_MB env var.",
                    bytes_to_mib(size.bytes),
                    max_memory_mb
                )));
            }

            log::info!(
                "Pre-allocating buffer for {} samples (~{} MB)",
                size.samples,
                bytes_to_mib(size.bytes)
            );
            size
        } else {
            DecodedBufferSizePlan::from_samples(0)?
        };

        let mut all_samples = Vec::new();
        reserve_decoded_samples(&mut all_samples, initial_size.samples)?;
        while let Some(samples) = self.decode_next_borrowed()? {
            append_decoded_samples_within_budget(
                &mut all_samples,
                samples,
                max_memory_mb,
                max_memory_bytes,
            )?;
        }

        let delay_trimmed = self.info.encoder_delay;
        let padding_trimmed = self.info.end_padding;

        if delay_trimmed > 0 || padding_trimmed > 0 {
            log::info!(
                "Decoded {} samples (gapless owner={}, delay={}, padding={})",
                all_samples.len(),
                self.gapless_owner.as_str(),
                delay_trimmed,
                padding_trimmed
            );
        } else {
            log::info!("Decoded {} total samples (f64)", all_samples.len());
        }

        Ok(all_samples)
    }

    /// Seek to `time_secs` using Symphonia's coarse seek mode.
    ///
    /// Seeking is **Coarse only** (`SeekMode::Coarse`): the decoder lands on a
    /// packet boundary at or before the requested time, so the realized
    /// position has bounded inaccuracy (see [`Self::SEEK_COARSE_TOLERANCE_FRAMES`]).
    /// A sample-exact (`Accurate`) mode is intentionally not offered.
    ///
    /// `samples_output` is reset so fallback end-padding accounting tracks the
    /// new position; for the track-fallback owner the realized position is
    /// converted into raw stream frames (presentation offset plus encoder
    /// delay, matching the raw cursor the no-seek path maintains), so end
    /// padding is still trimmed at the correct frame after a seek. Track-level
    /// encoder-delay trimming is **not** re-armed;
    /// native MP3/Vorbis decoders instead consume packet-local trim and reset
    /// preroll according to their codec state.
    pub fn seek(&mut self, time_secs: f64) -> Result<(), DecoderError> {
        use symphonia::core::formats::SeekTo;
        if self.frame_range.is_some() && !time_secs.is_finite() {
            return Err(DecoderError::Decoder("invalid seek time".to_string()));
        }
        let source_time_secs = self.frame_range.map_or(time_secs, |range| {
            let start_secs = range.start as f64 / f64::from(self.info.sample_rate);
            let end_secs = range.end as f64 / f64::from(self.info.sample_rate);
            (start_secs + time_secs.max(0.0)).min(end_secs)
        });
        let time = Time::try_from_secs_f64(source_time_secs)
            .ok_or_else(|| DecoderError::Decoder("invalid seek time".to_string()))?;
        let seek_to = SeekTo::Time {
            time,
            track_id: Some(self.track_id),
        };

        let seeked_to = self
            .format_reader
            .seek(symphonia::core::formats::SeekMode::Coarse, seek_to)
            .map_err(map_seek_error)?;

        self.decoder.reset();
        self.finished = false;
        // Track the realized seek position (in frames) so end-padding trimming
        // stays correct relative to the stream. Crucially, `at_stream_start`
        // is NOT reset to true here, so the post-seek stream is not re-trimmed
        // for encoder delay.
        let frame_offset = self
            .timestamp_to_frame_offset(seeked_to.actual_ts)
            .ok_or_else(|| {
                DecoderError::Decoder("seek timestamp overflows frame position".to_string())
            })?;
        self.samples_output = frame_offset.saturating_mul(self.info.channels as u64);
        self.presentation_frames = if self.gapless_owner.uses_track_fallback() {
            frame_offset.saturating_sub(u64::from(self.info.encoder_delay))
        } else {
            frame_offset
        };
        self.at_stream_start = false;

        Ok(())
    }

    fn timestamp_to_frame_offset(&self, timestamp: Timestamp) -> Option<u64> {
        // The track-fallback owner accounts `samples_output` in raw stream
        // frames: the no-seek path counts skipped leading delay into it, and
        // `raw_total_frames` includes the delay region. Containers that carry
        // priming stamp their packets with presentation timestamps starting
        // at `-delay` (Symphonia's CAF demuxer does this for both fixed and
        // variable packetization), so the raw position of a landed packet is
        // its presentation offset plus the delay, computed signed before
        // flooring at the true stream start. Native gapless owners account in
        // presentation frames and add nothing.
        let raw_delay_frames = if self.gapless_owner.uses_track_fallback() {
            self.info.encoder_delay
        } else {
            0
        };
        timestamp_to_frame_offset(
            timestamp,
            self.track_start_ts,
            self.track_time_base,
            self.info.sample_rate,
            raw_delay_frames,
        )
    }

    /// Realized first-decoded-frame position after the most recent seek, in
    /// frames. Returns `samples_output / channels`; immediately after a
    /// successful `seek()` this reflects the coarse seek target.
    ///
    /// The frame domain follows the gapless owner: the track-fallback owner
    /// counts raw stream frames (including any leading encoder-delay region),
    /// native MP3/Vorbis owners count presentation frames. For codecs without
    /// gapless metadata the two domains coincide.
    pub fn current_frame(&self) -> u64 {
        if let Some(range) = self.frame_range {
            return self
                .presentation_frames
                .min(range.end)
                .saturating_sub(range.start);
        }
        let channels = self.info.channels.max(1) as u64;
        self.samples_output / channels
    }
}

/// Map a Symphonia probe failure to a typed [`DecoderError`].
///
/// Genuinely unrecognized / unsupported container input surfaces as the typed
/// [`DecoderError::UnsupportedFormat`] rather than a stringly generic error.
/// Symphonia signals "no registered format matched the input" as either
/// `Error::Unsupported` or, for short/garbage byte streams that exhaust the
/// probe window, an `Error::IoError(UnexpectedEof)`; both mean "this is not a
/// container we can decode", so both map to `UnsupportedFormat`. Any other
/// failure keeps its description under [`DecoderError::Probe`] (documented
/// reason string).
fn map_probe_error(e: symphonia::core::errors::Error) -> DecoderError {
    use symphonia::core::errors::Error;
    match e {
        Error::Unsupported(_) => DecoderError::UnsupportedFormat,
        Error::IoError(io) if io.kind() == std::io::ErrorKind::UnexpectedEof => {
            DecoderError::UnsupportedFormat
        }
        other => DecoderError::Probe(other.to_string()),
    }
}

/// Map a Symphonia seek failure to a typed [`DecoderError`].
///
/// Unsupported/unseekable streams surface as [`DecoderError::UnsupportedFormat`]
/// rather than a stringly-typed generic error; other failures keep their
/// description under [`DecoderError::Decoder`].
fn map_seek_error(e: symphonia::core::errors::Error) -> DecoderError {
    use symphonia::core::errors::Error;
    match e {
        Error::Unsupported(_) => DecoderError::UnsupportedFormat,
        other => DecoderError::Decoder(other.to_string()),
    }
}

fn timestamp_to_frame_offset(
    timestamp: Timestamp,
    start_ts: Timestamp,
    time_base: Option<TimeBase>,
    sample_rate: u32,
    raw_delay_frames: u32,
) -> Option<u64> {
    let relative_ts = timestamp.get().checked_sub(start_ts.get())?;

    let presentation_frames = match time_base {
        None => i128::from(relative_ts),
        Some(time_base) => {
            i128::from(relative_ts)
                .checked_mul(i128::from(time_base.numer.get()))?
                .checked_mul(i128::from(sample_rate))?
                / i128::from(time_base.denom.get())
        }
    };

    // A coarse seek near the stream start can land on a packet inside the
    // encoder-delay region, whose presentation timestamp is negative. Adding
    // the raw delay before flooring keeps the raw position exact there
    // (presentation `-delay` is raw frame zero); the floor only defends
    // against a malformed container stamping before its own declared start.
    let raw_frames = presentation_frames.checked_add(i128::from(raw_delay_frames))?;
    u64::try_from(raw_frames.max(0)).ok()
}

#[cfg(test)]
mod streaming_tests {
    use super::{
        append_decoded_samples_within_budget, required_channel_count, required_sample_rate,
        timestamp_to_frame_offset, DecodedBufferSizePlan, GaplessOwner,
    };
    use symphonia::core::audio::Channels;
    use symphonia::core::codecs::audio::well_known::{
        CODEC_ID_AAC, CODEC_ID_ALAC, CODEC_ID_FLAC, CODEC_ID_MP3, CODEC_ID_PCM_S16LE,
        CODEC_ID_VORBIS,
    };
    use symphonia::core::units::{TimeBase, Timestamp};

    #[test]
    fn probe_rejects_missing_or_zero_sample_rate() {
        for sample_rate in [None, Some(0)] {
            assert!(required_sample_rate(sample_rate).is_err());
        }
        assert_eq!(required_sample_rate(Some(48_000)).unwrap(), 48_000);
    }

    #[test]
    fn probe_rejects_missing_or_empty_channel_layout() {
        assert!(required_channel_count(None).is_err());
        assert!(required_channel_count(Some(&Channels::None)).is_err());
        assert_eq!(
            required_channel_count(Some(&Channels::Discrete(2))).unwrap(),
            2
        );
    }

    #[test]
    fn seek_timestamp_uses_track_timebase_and_start_offset() {
        let time_base = TimeBase::try_new(1, 1_000).expect("valid timebase");

        assert_eq!(
            timestamp_to_frame_offset(
                Timestamp::new(975),
                Timestamp::new(-25),
                Some(time_base),
                48_000,
                0,
            ),
            Some(48_000)
        );
    }

    /// Priming-aware containers (Symphonia's CAF demuxer in both fixed and
    /// variable packetization) stamp packets with presentation timestamps
    /// starting at `-delay` while `Track::start_ts` stays zero. The 2026-08
    /// Seek accounting must use raw frames because the fallback delay/padding
    /// cursor runs in that domain. A presentation offset made post-seek
    /// positions `delay` frames too small and leaked end padding into output.
    #[test]
    fn seek_timestamp_converts_presentation_to_raw_for_fallback_delay() {
        // Mid-stream landing: raw = presentation + delay.
        assert_eq!(
            timestamp_to_frame_offset(
                Timestamp::new(48_000),
                Timestamp::new(0),
                None,
                48_000,
                2_112,
            ),
            Some(50_112)
        );

        // Landing on the first packet of a primed stream (pts = -delay) is
        // raw frame zero, not a clamped presentation zero.
        assert_eq!(
            timestamp_to_frame_offset(
                Timestamp::new(-2_112),
                Timestamp::new(0),
                None,
                48_000,
                2_112,
            ),
            Some(0)
        );

        // Landing inside the delay region keeps the exact raw offset.
        assert_eq!(
            timestamp_to_frame_offset(
                Timestamp::new(-2_000),
                Timestamp::new(0),
                None,
                48_000,
                2_112,
            ),
            Some(112)
        );

        // Without a fallback delay the presentation floor is preserved.
        assert_eq!(
            timestamp_to_frame_offset(Timestamp::new(-25), Timestamp::new(0), None, 48_000, 0),
            Some(0)
        );
    }

    #[test]
    fn decoded_buffer_size_plan_computes_exact_interleaved_geometry() {
        let plan = DecodedBufferSizePlan::from_frames(128, 6).expect("valid geometry");

        assert_eq!(plan.samples, 768);
        assert_eq!(plan.bytes, 6_144);
    }

    #[test]
    fn decoded_buffer_size_plan_rejects_frame_and_channel_overflow() {
        assert!(DecodedBufferSizePlan::from_frames(u64::MAX, 2).is_err());

        let overflowing_frames = (usize::MAX as u64 / 2) + 1;
        assert!(DecodedBufferSizePlan::from_frames(overflowing_frames, 2).is_err());
        assert!(DecodedBufferSizePlan::from_samples(usize::MAX).is_err());
    }

    #[test]
    fn decoded_buffer_budget_rejection_does_not_mutate_destination() {
        let mut destination = vec![0.25];
        let original = destination.clone();

        let error = append_decoded_samples_within_budget(
            &mut destination,
            &[0.5, 0.75],
            0,
            2 * std::mem::size_of::<f64>(),
        )
        .expect_err("three samples exceed the two-sample budget");

        assert!(error.to_string().contains("Memory limit exceeded"));
        assert_eq!(destination, original);
    }

    #[test]
    fn gapless_owner_is_native_only_for_decoders_that_consume_the_option() {
        assert_eq!(
            GaplessOwner::for_codec(CODEC_ID_MP3),
            GaplessOwner::NativeDecoder
        );
        assert_eq!(
            GaplessOwner::for_codec(CODEC_ID_VORBIS),
            GaplessOwner::NativeDecoder
        );
        assert_eq!(
            GaplessOwner::for_codec(CODEC_ID_AAC),
            GaplessOwner::TrackFallback
        );
        assert_eq!(
            GaplessOwner::for_codec(CODEC_ID_FLAC),
            GaplessOwner::TrackFallback
        );
        assert_eq!(
            GaplessOwner::for_codec(CODEC_ID_ALAC),
            GaplessOwner::TrackFallback
        );
        assert_eq!(
            GaplessOwner::for_codec(CODEC_ID_PCM_S16LE),
            GaplessOwner::TrackFallback
        );
    }
}
