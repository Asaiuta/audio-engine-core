//! Worker-side adapter for the pinned pure-Rust time-stretch kernel.
//!
//! The processing cycle has an exact source-frame demand and may run longer
//! than one audio callback period. Drive it from a worker and deliver its
//! output through a separately bounded application-owned queue.

use std::time::Instant;

use thiserror::Error;
use timestretch_core::{NativeProcessor, RatioAdjustment};

const SUPPORTED_SAMPLE_RATES: [u32; 3] = [44_100, 48_000, 96_000];
const MIN_RATIO: f32 = 0.5;
const MAX_RATIO: f32 = 2.0;

/// Progress and maximum indivisible kernel-step duration for one cycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StretchCycle {
    /// Number of frames made available in the processor's output buffers.
    pub frames: usize,
    /// Longest native processing step measured during this cycle, in ns.
    pub max_step_ns: u64,
}

/// Error returned by stretch setup and cycle operations.
#[derive(Debug, Clone, Error)]
#[non_exhaustive]
pub enum StretchError {
    /// The kernel supports only 44.1, 48, and 96 kHz input.
    #[error("time stretch does not support sample rate {sample_rate_hz} Hz")]
    UnsupportedSampleRate {
        /// Rejected source sample rate in hertz.
        sample_rate_hz: u32,
    },
    /// The kernel supports mono and stereo input.
    #[error("time stretch supports one or two channels, got {channels}")]
    UnsupportedChannelCount {
        /// Rejected channel count.
        channels: usize,
    },
    /// A requested speed ratio is outside the supported finite range.
    #[error("time-stretch speed ratio must be finite and in 0.5..=2.0")]
    InvalidSpeedRatio,
    /// A requested pitch ratio is outside the supported finite range.
    #[error("time-stretch pitch ratio must be finite and in 0.5..=2.0")]
    InvalidPitchRatio,
    /// An input block did not contain exactly the requested interleaved frame count.
    #[error("time-stretch input has {actual_samples} samples, expected {expected_samples}")]
    InvalidInputLength {
        /// Required interleaved sample count.
        expected_samples: usize,
        /// Supplied interleaved sample count.
        actual_samples: usize,
    },
    /// An output range exceeded the valid frames in the latest cycle.
    #[error(
        "time-stretch output range {start_frame}..{end_frame} exceeds {valid_frames} valid frames"
    )]
    InvalidOutputRange {
        /// First frame requested from the current output block.
        start_frame: usize,
        /// Exclusive end frame requested from the current output block.
        end_frame: usize,
        /// Frames produced by the latest successful cycle.
        valid_frames: usize,
    },
    /// The destination does not contain exactly the requested interleaved sample count.
    #[error("time-stretch output has {actual_samples} samples, expected {expected_samples}")]
    InvalidOutputLength {
        /// Required interleaved sample count.
        expected_samples: usize,
        /// Supplied interleaved sample count.
        actual_samples: usize,
    },
    /// A checked adapter-buffer size calculation overflowed.
    #[error("time-stretch {buffer} capacity overflow")]
    CapacityOverflow {
        /// Logical buffer whose capacity calculation overflowed.
        buffer: &'static str,
    },
    /// The pinned kernel rejected an operation or returned invalid ratio data.
    #[error("time-stretch kernel failed during {operation}: {message}")]
    Backend {
        /// Kernel operation that failed.
        operation: &'static str,
        /// Backend diagnostic captured outside the realtime callback.
        message: String,
    },
}

/// Preallocated adapter around the worker-side time-stretch kernel.
///
/// The kernel accepts only mono or stereo streams at 44.1, 48, or 96 kHz.
/// Construction, ratio changes, cycle processing, and destruction belong on a
/// worker/control thread. The type does not implement StreamingProcessor
/// because its exact-demand cycles are not bounded by callback deadlines.
///
/// See StreamingProcessor for the separate callback-facing processor lifecycle.
pub struct StretchProcessor {
    core: NativeProcessor,
    achieved_speed: f64,
    channels: usize,
    input: [Vec<f32>; 2],
    output: [Vec<f32>; 2],
    valid_output_frames: usize,
}

impl StretchProcessor {
    /// Construct a worker-side processor for a supported sample rate and layout.
    pub fn new(sample_rate_hz: u32, channels: usize) -> Result<Self, StretchError> {
        if !SUPPORTED_SAMPLE_RATES.contains(&sample_rate_hz) {
            return Err(StretchError::UnsupportedSampleRate { sample_rate_hz });
        }
        if !(1..=2).contains(&channels) {
            return Err(StretchError::UnsupportedChannelCount { channels });
        }

        let core = NativeProcessor::new(sample_rate_hz, channels)
            .map_err(|error| backend_error("construction", error))?;
        let input_frames = core.input_capacity();
        let output_frames = core.output_capacity();
        let input = adapter_buffers(input_frames, channels, "input")?;
        let output = adapter_buffers(output_frames, channels, "output")?;

        Ok(Self {
            core,
            achieved_speed: 1.0,
            channels,
            input,
            output,
            valid_output_frames: 0,
        })
    }

    /// Set speed and pitch ratios and return the achieved values.
    ///
    /// Both ratios must be finite and between 0.5 and 2.0. Call this between
    /// cycles on the worker thread before processing with the new values.
    pub fn set_ratio(&mut self, speed: f32, pitch_ratio: f32) -> Result<(f32, f32), StretchError> {
        if !speed.is_finite() || !(MIN_RATIO..=MAX_RATIO).contains(&speed) {
            return Err(StretchError::InvalidSpeedRatio);
        }
        if !pitch_ratio.is_finite() || !(MIN_RATIO..=MAX_RATIO).contains(&pitch_ratio) {
            return Err(StretchError::InvalidPitchRatio);
        }

        let (status, stretch, achieved_pitch) = self
            .core
            .set_ratio(1.0 / speed, pitch_ratio, RatioAdjustment::Stretch, false)
            .map_err(|error| backend_error("ratio update", error))?;
        if status != 0 || !stretch.is_finite() || stretch <= 0.0 {
            return Err(StretchError::Backend {
                operation: "ratio update",
                message: "kernel rejected the requested ratio".to_owned(),
            });
        }
        if !achieved_pitch.is_finite() || achieved_pitch <= 0.0 {
            return Err(StretchError::Backend {
                operation: "ratio update",
                message: "kernel returned an invalid achieved pitch ratio".to_owned(),
            });
        }

        self.achieved_speed = 1.0 / f64::from(stretch);
        Ok((self.achieved_speed as f32, achieved_pitch))
    }

    /// Return the achieved playback speed ratio after the latest ratio update.
    pub fn achieved_speed(&self) -> f64 {
        self.achieved_speed
    }

    /// Return the exact interleaved source-frame demand for the next cycle.
    pub fn demand(&self) -> Result<usize, StretchError> {
        self.core
            .frames_needed(0)
            .map_err(|error| backend_error("input demand", error))
    }

    /// Return the startup source-frame demand required before normal cycles.
    pub fn prefill_frames(&self) -> usize {
        self.core.prefill_frames()
    }

    /// Return the leading output frames excluded by the stream adapter.
    pub fn initial_unused_frames(&self) -> usize {
        self.core.initial_unused_frames()
    }

    /// Return the maximum source frames accepted by the preallocated adapter.
    pub fn input_capacity_frames(&self) -> usize {
        self.core.input_capacity()
    }

    /// Return the maximum output frames produced by one kernel cycle.
    pub fn output_capacity_frames(&self) -> usize {
        self.core.output_capacity()
    }

    /// Process one exact-demand input block after startup prefill.
    pub fn process(&mut self, input: &[f64]) -> Result<StretchCycle, StretchError> {
        self.run(input, false)
    }

    /// Prime a new stream using its exact startup input demand.
    pub fn prefill(&mut self, input: &[f64]) -> Result<StretchCycle, StretchError> {
        self.run(input, true)
    }

    fn run(&mut self, input: &[f64], startup: bool) -> Result<StretchCycle, StretchError> {
        self.valid_output_frames = 0;
        let input_frames = if startup {
            self.core.prefill_frames()
        } else {
            self.demand()?
        };
        let expected_samples =
            input_frames
                .checked_mul(self.channels)
                .ok_or(StretchError::CapacityOverflow {
                    buffer: "interleaved input",
                })?;
        if input.len() != expected_samples {
            return Err(StretchError::InvalidInputLength {
                expected_samples,
                actual_samples: input.len(),
            });
        }
        if input_frames > self.input_capacity_frames() {
            return Err(StretchError::Backend {
                operation: "input adaptation",
                message: "kernel demand exceeded the preallocated input capacity".to_owned(),
            });
        }

        for (frame, samples) in input.chunks_exact(self.channels).enumerate() {
            for (channel, &sample) in samples.iter().enumerate() {
                self.input[channel][frame] = sample as f32;
            }
        }

        let planar_input = [
            &self.input[0][..input_frames],
            &self.input[1][..input_frames * usize::from(self.channels == 2)],
        ];
        let mut max_step_ns = 0;
        let produced_frames = if startup {
            let start = Instant::now();
            let produced = {
                let [left, right] = &mut self.output;
                let mut planar_output = [left.as_mut_slice(), right.as_mut_slice()];
                self.core
                    .prefill(
                        &planar_input[..self.channels],
                        Some(&mut planar_output[..self.channels]),
                    )
                    .map_err(|error| backend_error("startup prefill", error))?
            };
            max_step_ns = elapsed_ns(start);
            produced
        } else {
            self.core
                .queue(&planar_input[..self.channels])
                .map_err(|error| backend_error("input queue", error))?;
            for _ in 0..self.core.process_calls() {
                let start = Instant::now();
                self.core
                    .step()
                    .map_err(|error| backend_error("processing step", error))?;
                max_step_ns = max_step_ns.max(elapsed_ns(start));
            }
            let [left, right] = &mut self.output;
            let mut planar_output = [left.as_mut_slice(), right.as_mut_slice()];
            self.core
                .read(&mut planar_output[..self.channels])
                .map_err(|error| backend_error("output collection", error))?
        };

        if produced_frames > self.output_capacity_frames() {
            return Err(StretchError::Backend {
                operation: "output collection",
                message: "kernel returned more frames than the output capacity".to_owned(),
            });
        }
        self.valid_output_frames = produced_frames;

        Ok(StretchCycle {
            frames: produced_frames,
            max_step_ns,
        })
    }

    /// Copy an output-frame range from the current cycle into interleaved f64 storage.
    pub fn copy_output_frames(
        &self,
        start_frame: usize,
        frames: usize,
        interleaved: &mut [f64],
    ) -> Result<(), StretchError> {
        let end_frame =
            start_frame
                .checked_add(frames)
                .ok_or(StretchError::InvalidOutputRange {
                    start_frame,
                    end_frame: usize::MAX,
                    valid_frames: self.valid_output_frames,
                })?;
        if end_frame > self.valid_output_frames {
            return Err(StretchError::InvalidOutputRange {
                start_frame,
                end_frame,
                valid_frames: self.valid_output_frames,
            });
        }
        let expected_samples =
            frames
                .checked_mul(self.channels)
                .ok_or(StretchError::CapacityOverflow {
                    buffer: "interleaved output",
                })?;
        if interleaved.len() != expected_samples {
            return Err(StretchError::InvalidOutputLength {
                expected_samples,
                actual_samples: interleaved.len(),
            });
        }

        for (offset, frame) in interleaved.chunks_exact_mut(self.channels).enumerate() {
            let source_frame = start_frame + offset;
            for (channel, sample) in frame.iter_mut().enumerate() {
                *sample = f64::from(self.output[channel][source_frame]);
            }
        }
        Ok(())
    }

    /// Exact capacity of the planar f32 adapter buffers in bytes.
    pub fn adapter_bytes(&self) -> usize {
        self.input
            .iter()
            .chain(&self.output)
            .map(|buffer| buffer.capacity() * std::mem::size_of::<f32>())
            .sum()
    }

    /// Kernel-owned Rust buffer bytes, excluding opaque FFT plans.
    pub fn kernel_buffer_bytes(&self) -> usize {
        self.core.owned_buffer_bytes()
    }
}

fn adapter_buffers(
    frames_per_channel: usize,
    channels: usize,
    name: &'static str,
) -> Result<[Vec<f32>; 2], StretchError> {
    let sample_count = frames_per_channel
        .checked_mul(channels)
        .ok_or(StretchError::CapacityOverflow { buffer: name })?;
    sample_count
        .checked_mul(std::mem::size_of::<f32>())
        .ok_or(StretchError::CapacityOverflow { buffer: name })?;

    Ok(std::array::from_fn(|channel| {
        let frames = frames_per_channel * usize::from(channel < channels);
        vec![0.0; frames]
    }))
}

fn backend_error<E: std::fmt::Display>(operation: &'static str, error: E) -> StretchError {
    StretchError::Backend {
        operation,
        message: error.to_string(),
    }
}

fn elapsed_ns(start: Instant) -> u64 {
    u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests;
