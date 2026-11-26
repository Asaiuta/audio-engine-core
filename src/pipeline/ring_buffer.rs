//! Dedicated `RingBuffer` submodule.
//!
//! Moved out of `pipeline.rs` so the decode-side producer/consumer conduit
//! has its own home; the historical crate-root `RingBuffer` re-export and the
//! `pipeline::RingBuffer` path are unchanged.

use thiserror::Error;

/// Simple ring buffer for audio data.
///
/// Uses monotonic counters (frames_written, frames_consumed) for clean overflow
/// handling.
///
/// # Support status
///
/// Supported, but not used by any other type in this crate. It exists for a
/// consuming application that needs a decode-side producer/consumer conduit;
/// the callback path built by [`PlaybackPipeline`](super::PlaybackPipeline) does not use it and needs no
/// intermediate buffer. It is not a realtime-safe allocator boundary either:
/// [`Self::new`] allocates, so construct it during setup.
///
/// [`Self::write`] is deliberately silent. An overflow is reported through the
/// returned consumed position and [`Self::overflow_count`], because a caller may
/// legitimately drive this from an audio callback, where logging is forbidden
/// (see the realtime-safety spec).
pub struct RingBuffer {
    data: Vec<f64>,
    capacity_frames: usize,
    channels: usize,
    /// Total frames written (monotonically increasing)
    frames_written: u64,
    /// Total frames consumed by readers (monotonically increasing)
    frames_consumed: u64,
    /// Number of overflow events
    overflow_count: u64,
}

/// Invalid geometry or storage-allocation failure while creating a ring buffer.
#[derive(Debug, Error)]
pub enum RingBufferError {
    /// Ring buffers require at least one frame of storage.
    #[error("capacity_frames must be greater than zero")]
    ZeroCapacity,
    /// Interleaved audio requires at least one channel.
    #[error("channels must be greater than zero")]
    ZeroChannels,
    /// The requested frame and channel counts cannot be represented as a sample count.
    #[error("ring buffer sample count overflows usize")]
    CapacityOverflow,
    /// The requested storage could not be reserved.
    #[error("failed to reserve ring buffer storage: {0}")]
    Allocation(#[from] std::collections::TryReserveError),
}

impl RingBuffer {
    /// Create a ring buffer with fixed interleaved `f64` storage.
    ///
    /// Panics when the geometry is invalid or storage cannot be reserved. Use
    /// [`Self::try_new`] when construction errors must be handled explicitly.
    pub fn new(capacity_frames: usize, channels: usize) -> Self {
        Self::try_new(capacity_frames, channels)
            .expect("RingBuffer::new requires valid geometry and available storage")
    }

    /// Create a ring buffer, returning invalid geometry or allocation errors.
    pub fn try_new(capacity_frames: usize, channels: usize) -> Result<Self, RingBufferError> {
        if capacity_frames == 0 {
            return Err(RingBufferError::ZeroCapacity);
        }
        if channels == 0 {
            return Err(RingBufferError::ZeroChannels);
        }
        let sample_count = capacity_frames
            .checked_mul(channels)
            .ok_or(RingBufferError::CapacityOverflow)?;
        let mut data = Vec::new();
        data.try_reserve_exact(sample_count)?;
        data.resize(sample_count, 0.0);

        Ok(Self {
            data,
            capacity_frames,
            channels,
            frames_written: 0,
            frames_consumed: 0,
            overflow_count: 0,
        })
    }

    /// Write frames to the buffer, returns number of frames written
    /// If buffer would overflow, drops the oldest data (ring buffer behavior)
    /// Returns (frames_written, overflow_new_consumed) — overflow_new_consumed is
    /// the updated frames_consumed value that external read positions must respect.
    ///
    /// Never logs: see the type-level support note. Poll
    /// [`Self::overflow_count`] from the control thread instead.
    pub fn write(&mut self, samples: &[f64]) -> (usize, Option<u64>) {
        let frames_to_write = samples.len() / self.channels;
        let samples_to_write = frames_to_write * self.channels;

        if frames_to_write == 0 {
            return (0, None);
        }

        let frames_in_buffer = self
            .frames_written
            .saturating_sub(self.frames_consumed)
            .min(self.capacity_frames as u64) as usize;
        let available_space = self.capacity_frames - frames_in_buffer;

        let overflow_consumed = if frames_to_write > available_space {
            // Overflow detected - advance consumer position to make room
            // This effectively drops the oldest frames
            let overflow_frames = frames_to_write - available_space;
            self.frames_consumed = self.frames_consumed.saturating_add(overflow_frames as u64);
            self.overflow_count = self.overflow_count.saturating_add(1);
            Some(self.frames_consumed)
        } else {
            None
        };

        // Write samples using at most two contiguous copies split at the wrap boundary.
        let frames_to_copy = frames_to_write.min(self.capacity_frames);
        let source_frame_offset = frames_to_write - frames_to_copy;
        let source_sample_offset = source_frame_offset * self.channels;
        let write_frame = ((self.frames_written % self.capacity_frames as u64) as usize
            + source_frame_offset)
            % self.capacity_frames;
        self.copy_frames_from_slice(
            write_frame,
            &samples[source_sample_offset..samples_to_write],
            frames_to_copy,
        );

        self.frames_written += frames_to_write as u64;
        (frames_to_write, overflow_consumed)
    }

    /// Read frames from the buffer at a given position
    pub fn read(&self, start_frame: u64, output: &mut [f64]) -> usize {
        if start_frame < self.oldest_available_frame() || start_frame >= self.frames_written {
            return 0;
        }

        let frames_to_read = output.len() / self.channels;
        let available = usize::try_from(self.frames_written - start_frame).unwrap_or(usize::MAX);
        let actual_frames = frames_to_read.min(available);

        if actual_frames == 0 {
            return 0;
        }

        let read_frame = (start_frame % self.capacity_frames as u64) as usize;
        self.copy_frames_to_slice(
            read_frame,
            &mut output[..actual_frames * self.channels],
            actual_frames,
        );

        actual_frames
    }

    fn copy_frames_from_slice(&mut self, start_frame: usize, source: &[f64], frames: usize) {
        let first_frames = frames.min(self.capacity_frames - start_frame);
        let first_samples = first_frames * self.channels;
        let start_sample = start_frame * self.channels;

        self.data[start_sample..start_sample + first_samples]
            .copy_from_slice(&source[..first_samples]);

        let remaining_frames = frames - first_frames;
        if remaining_frames > 0 {
            let remaining_samples = remaining_frames * self.channels;
            self.data[..remaining_samples]
                .copy_from_slice(&source[first_samples..first_samples + remaining_samples]);
        }
    }

    fn copy_frames_to_slice(&self, start_frame: usize, output: &mut [f64], frames: usize) {
        let first_frames = frames.min(self.capacity_frames - start_frame);
        let first_samples = first_frames * self.channels;
        let start_sample = start_frame * self.channels;

        output[..first_samples]
            .copy_from_slice(&self.data[start_sample..start_sample + first_samples]);

        let remaining_frames = frames - first_frames;
        if remaining_frames > 0 {
            let remaining_samples = remaining_frames * self.channels;
            output[first_samples..first_samples + remaining_samples]
                .copy_from_slice(&self.data[..remaining_samples]);
        }
    }

    /// Update consumed position (call after reading)
    pub fn advance_read_pos(&mut self, frames: u64) {
        self.frames_consumed = self
            .frames_consumed
            .saturating_add(frames)
            .min(self.frames_written);
    }

    /// Get number of frames available for reading from a given position
    pub fn available_frames(&self, read_pos: u64) -> u64 {
        if read_pos < self.oldest_available_frame() {
            0
        } else {
            self.frames_written.saturating_sub(read_pos)
        }
    }

    /// Get total frames written
    pub fn total_written(&self) -> u64 {
        self.frames_written
    }

    /// Get overflow count
    pub fn overflow_count(&self) -> u64 {
        self.overflow_count
    }

    fn oldest_available_frame(&self) -> u64 {
        self.frames_consumed.max(
            self.frames_written
                .saturating_sub(self.capacity_frames as u64),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn samples(frames: usize, channels: usize, start: f64) -> Vec<f64> {
        (0..frames * channels).map(|i| start + i as f64).collect()
    }

    #[test]
    fn fallible_constructor_rejects_invalid_geometry() {
        assert!(matches!(
            RingBuffer::try_new(0, 2),
            Err(RingBufferError::ZeroCapacity)
        ));
        assert!(matches!(
            RingBuffer::try_new(4, 0),
            Err(RingBufferError::ZeroChannels)
        ));
        assert!(matches!(
            RingBuffer::try_new(usize::MAX, 2),
            Err(RingBufferError::CapacityOverflow)
        ));
        assert!(matches!(
            RingBuffer::try_new(usize::MAX / 2 + 1, 1),
            Err(RingBufferError::Allocation(_))
        ));
    }

    #[test]
    fn stale_positions_are_unavailable_after_overflow() {
        let mut buffer = RingBuffer::new(4, 1);
        let input = [1.0, 2.0, 3.0, 4.0, 5.0, 6.0];
        assert_eq!(buffer.write(&input), (6, Some(2)));

        let mut output = [99.0; 4];
        assert_eq!(buffer.read(0, &mut output), 0);
        assert_eq!(output, [99.0; 4]);
        assert_eq!(buffer.available_frames(0), 0);
        assert_eq!(buffer.read(2, &mut output), 4);
        assert_eq!(output, [3.0, 4.0, 5.0, 6.0]);
    }

    #[test]
    fn advancing_read_position_never_moves_past_written_frames() {
        let mut buffer = RingBuffer::new(4, 1);
        assert_eq!(buffer.write(&[1.0, 2.0]), (2, None));
        buffer.advance_read_pos(u64::MAX);
        assert_eq!(buffer.available_frames(0), 0);
        assert_eq!(buffer.available_frames(2), 0);
        assert_eq!(buffer.available_frames(u64::MAX), 0);
        assert_eq!(buffer.write(&[3.0]), (1, None));
        let mut output = [99.0; 4];
        assert_eq!(buffer.read(u64::MAX, &mut output), 0);
        assert_eq!(buffer.read(2, &mut output), 1);
        assert_eq!(output[0], 3.0);
    }

    #[test]
    fn ring_buffer_reads_back_exact_capacity() {
        let mut buffer = RingBuffer::new(4, 2);
        let input = samples(4, 2, 1.0);
        let mut output = vec![0.0; input.len()];

        assert_eq!(buffer.write(&input), (4, None));
        assert_eq!(buffer.read(0, &mut output), 4);
        assert_eq!(output, input);
    }

    #[test]
    fn ring_buffer_write_and_read_wrap_preserve_order() {
        let mut buffer = RingBuffer::new(4, 2);
        let first = samples(3, 2, 1.0);
        let second = samples(3, 2, 101.0);

        assert_eq!(buffer.write(&first), (3, None));
        buffer.advance_read_pos(2);
        assert_eq!(buffer.write(&second), (3, None));

        let mut output = vec![0.0; 4 * 2];
        assert_eq!(buffer.read(2, &mut output), 4);

        let mut expected = first[2 * 2..].to_vec();
        expected.extend_from_slice(&second);
        assert_eq!(output, expected);
    }

    #[test]
    fn ring_buffer_overflow_keeps_newest_frames_and_reports_consumed_position() {
        let mut buffer = RingBuffer::new(4, 2);
        let input = samples(6, 2, 1.0);
        let mut output = vec![0.0; 4 * 2];

        assert_eq!(buffer.write(&input), (6, Some(2)));
        assert_eq!(buffer.overflow_count(), 1);
        assert_eq!(buffer.read(2, &mut output), 4);
        assert_eq!(output, input[2 * 2..].to_vec());
    }

    #[test]
    fn ring_buffer_empty_read_leaves_output_untouched() {
        let buffer = RingBuffer::new(4, 2);
        let mut output = vec![42.0; 4];

        assert_eq!(buffer.read(0, &mut output), 0);
        assert_eq!(output, vec![42.0; 4]);
    }

    #[test]
    fn ring_buffer_partial_read_only_copies_available_frames() {
        let mut buffer = RingBuffer::new(8, 2);
        let input = samples(2, 2, 1.0);
        let mut output = vec![42.0; 4 * 2];

        assert_eq!(buffer.write(&input), (2, None));
        assert_eq!(buffer.read(0, &mut output), 2);
        assert_eq!(&output[..4], &input[..]);
        assert_eq!(&output[4..], &[42.0; 4]);
    }

    #[test]
    fn ring_buffer_wrap_preserves_multichannel_interleaving() {
        let channels = 6;
        let mut buffer = RingBuffer::new(4, channels);
        let first = samples(3, channels, 1.0);
        let second = samples(3, channels, 101.0);

        assert_eq!(buffer.write(&first), (3, None));
        buffer.advance_read_pos(2);
        assert_eq!(buffer.write(&second), (3, None));

        let mut output = vec![0.0; 4 * channels];
        assert_eq!(buffer.read(2, &mut output), 4);

        let mut expected = first[2 * channels..].to_vec();
        expected.extend_from_slice(&second);
        assert_eq!(output, expected);
    }
}
