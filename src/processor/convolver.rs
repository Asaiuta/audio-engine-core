//! FFT-based convolution for FIR filters.
//!
//! Short and medium impulse responses use a classic overlap-save engine. Long
//! impulse responses use a partitioned engine. Very long stereo responses add a
//! larger late tier whose transforms and multiply-adds are distributed across frames.

use realfft::{ComplexToReal, RealFftPlanner, RealToComplex};
use rustfft::num_complex::Complex;
use std::sync::Arc;

use super::traits::ProcessError;
use crate::audio_block::AudioBlockRef;

mod late;
use late::LateTail;

/// Per-channel IR length above which [`FFTConvolver::new`] selects the
/// partitioned path.
///
/// The value keeps FIR EQ tap counts through 2047 on overlap-save and routes
/// longer room/reverb IRs to partitioned convolution. Re-run
/// `audio_convolver_perf` and `audio_fir_eq_perf` before changing it.
pub const PARTITIONED_CONVOLUTION_IR_THRESHOLD: usize = 4_096;

/// Base partition size used by the long-IR convolution path.
pub const PARTITIONED_CONVOLUTION_PARTITION_SIZE: usize = 1_024;

/// Direct accumulation is cheaper than an FFT for this bounded short-FIR range.
/// The crossover is guarded by `audio_convolver_perf` cases from 1 through 32 taps.
const DIRECT_CONVOLUTION_MAX_IR_FRAMES: usize = 8;
const ADAPTIVE_OVERLAP_SAVE_MIN_IR_FRAMES: usize = 2_049;
const ADAPTIVE_OVERLAP_SAVE_SMALL_FFT_SIZE: usize = 4_096;
// The measured short-callback floor keeps the small plan useful through 4033 taps.
const ADAPTIVE_OVERLAP_SAVE_MIN_CALLBACK_FRAMES: usize = 64;
const ADAPTIVE_OVERLAP_SAVE_MAX_IR_FRAMES: usize =
    ADAPTIVE_OVERLAP_SAVE_SMALL_FFT_SIZE - ADAPTIVE_OVERLAP_SAVE_MIN_CALLBACK_FRAMES + 1;

/// Runtime convolution strategy selected for an [`FFTConvolver`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConvolutionStrategy {
    /// Direct accumulation for very short IRs and overlap-save for other short IRs.
    OverlapSave,
    /// Head/tail partitioned convolution, with a larger late tier for long IRs.
    Partitioned,
}

/// High-performance FFT convolver.
///
/// Zero-allocation implementation: all scratch buffers are pre-allocated at
/// construction time so checked `process_into`/`process_inplace` calls are
/// realtime-safe and return typed geometry errors without allocation.
#[derive(Clone)]
pub struct FFTConvolver {
    engine: ConvolverEngine,
}

#[derive(Clone)]
enum ConvolverEngine {
    OverlapSave(OverlapSaveConvolver),
    Partitioned(Box<PartitionedConvolver>),
    Direct(DirectConvolver),
    AdaptiveOverlapSave(AdaptiveOverlapSaveConvolver),
}

impl FFTConvolver {
    /// Constructs a convolver after validating the public interleaved IR boundary.
    pub fn new(ir_data: &[f64], channels: usize) -> Result<Self, ProcessError> {
        let block = AudioBlockRef::new(ir_data, channels)?;
        if block.frames() == 0 {
            return Err(ProcessError::InvalidGeometry {
                processor: "FFTConvolver",
                operation: "construct",
                message: "impulse response must contain at least one complete frame",
            });
        }
        Self::from_validated_ir(ir_data, channels, block.frames())
    }

    fn from_validated_ir(
        ir_data: &[f64],
        channels: usize,
        ir_len_per_ch: usize,
    ) -> Result<Self, ProcessError> {
        let engine = if ir_len_per_ch <= DIRECT_CONVOLUTION_MAX_IR_FRAMES {
            ConvolverEngine::Direct(DirectConvolver::new(ir_data, channels, ir_len_per_ch))
        } else if ir_len_per_ch > PARTITIONED_CONVOLUTION_IR_THRESHOLD {
            ConvolverEngine::Partitioned(Box::new(PartitionedConvolver::new(ir_data, channels)?))
        } else if (ADAPTIVE_OVERLAP_SAVE_MIN_IR_FRAMES..=ADAPTIVE_OVERLAP_SAVE_MAX_IR_FRAMES)
            .contains(&ir_len_per_ch)
        {
            ConvolverEngine::AdaptiveOverlapSave(AdaptiveOverlapSaveConvolver::new(
                ir_data, channels,
            ))
        } else {
            ConvolverEngine::OverlapSave(OverlapSaveConvolver::new(ir_data, channels))
        };

        Ok(Self { engine })
    }

    /// Get the IR length per channel.
    pub fn ir_length(&self) -> usize {
        match &self.engine {
            ConvolverEngine::Direct(engine) => engine.ir_len,
            ConvolverEngine::OverlapSave(engine) => engine.ir_length(),
            ConvolverEngine::AdaptiveOverlapSave(engine) => engine.ir_length(),
            ConvolverEngine::Partitioned(engine) => engine.ir_length(),
        }
    }

    /// Number of interleaved channels this kernel was configured to process.
    pub fn channels(&self) -> usize {
        match &self.engine {
            ConvolverEngine::Direct(engine) => engine.channels,
            ConvolverEngine::OverlapSave(engine) => engine.channels,
            ConvolverEngine::AdaptiveOverlapSave(engine) => engine.channels(),
            ConvolverEngine::Partitioned(engine) => engine.channels,
        }
    }

    /// Get the transform size associated with the active short/long convolution path.
    ///
    /// Very short direct-FIR kernels report their equivalent overlap-save size so
    /// existing diagnostics retain the same value for the same IR geometry.
    pub fn fft_size(&self) -> usize {
        match &self.engine {
            ConvolverEngine::Direct(engine) => engine.fft_size,
            ConvolverEngine::OverlapSave(engine) => engine.fft_size(),
            ConvolverEngine::AdaptiveOverlapSave(engine) => engine.fft_size(),
            ConvolverEngine::Partitioned(engine) => engine.fft_size(),
        }
    }

    /// Return the selected convolution strategy.
    pub fn strategy(&self) -> ConvolutionStrategy {
        match &self.engine {
            ConvolverEngine::Direct(_) => ConvolutionStrategy::OverlapSave,
            ConvolverEngine::OverlapSave(_) => ConvolutionStrategy::OverlapSave,
            ConvolverEngine::AdaptiveOverlapSave(_) => ConvolutionStrategy::OverlapSave,
            ConvolverEngine::Partitioned(_) => ConvolutionStrategy::Partitioned,
        }
    }

    /// Return the base partition size for long-IR mode.
    pub fn partition_size(&self) -> Option<usize> {
        match &self.engine {
            ConvolverEngine::Direct(_) => None,
            ConvolverEngine::OverlapSave(_) => None,
            ConvolverEngine::AdaptiveOverlapSave(_) => None,
            ConvolverEngine::Partitioned(engine) => Some(engine.partition_size()),
        }
    }

    /// Reset internal state. Call this when starting a new track to avoid artifacts.
    pub fn reset(&mut self) {
        match &mut self.engine {
            ConvolverEngine::Direct(engine) => engine.reset(),
            ConvolverEngine::OverlapSave(engine) => engine.reset(),
            ConvolverEngine::AdaptiveOverlapSave(engine) => engine.reset(),
            ConvolverEngine::Partitioned(engine) => engine.reset(),
        }
    }

    /// Process audio block with zero allocation.
    ///
    /// # Arguments
    /// * `input` - Input samples in interleaved format
    /// * `output` - Output buffer (must be same size as input)
    ///
    /// # Safety
    /// This method is real-time safe: no heap allocations, no mutex, no syscalls.
    #[inline]
    pub fn process_into(&mut self, input: &[f64], output: &mut [f64]) -> Result<(), ProcessError> {
        self.try_process_into(input, output)
    }

    #[inline]
    fn process_into_validated(
        &mut self,
        input: &[f64],
        output: &mut [f64],
    ) -> Result<(), ProcessError> {
        match &mut self.engine {
            ConvolverEngine::Direct(engine) => {
                engine.process_into(input, output);
                Ok(())
            }
            ConvolverEngine::OverlapSave(engine) => {
                engine.process_into(input, output);
                Ok(())
            }
            ConvolverEngine::AdaptiveOverlapSave(engine) => {
                engine.process_into(input, output);
                Ok(())
            }
            ConvolverEngine::Partitioned(engine) => engine.process_into(input, output),
        }
    }

    /// Checked zero-allocation processing entry point.
    pub fn try_process_into(
        &mut self,
        input: &[f64],
        output: &mut [f64],
    ) -> Result<(), ProcessError> {
        let input_block = AudioBlockRef::new(input, self.channels())?;
        let output_block = AudioBlockRef::new(output, self.channels())?;
        if input_block.frames() != output_block.frames() {
            return Err(ProcessError::InvalidGeometry {
                processor: "FFTConvolver",
                operation: "process_into",
                message: "input and output must contain the same number of complete frames",
            });
        }
        self.process_into_validated(input, output)
    }

    /// Process audio block, returning a new Vec (convenience wrapper).
    ///
    /// Note: This method allocates. For real-time use, prefer `process_into`.
    pub fn process(&mut self, input: &[f64]) -> Result<Vec<f64>, ProcessError> {
        let mut output = vec![0.0; input.len()];
        self.process_into(input, &mut output)?;
        Ok(output)
    }

    /// Process audio block in-place with zero allocation.
    ///
    /// Uses internal scratch buffers for temporary storage.
    #[inline]
    pub fn process_inplace(&mut self, buf: &mut [f64]) -> Result<(), ProcessError> {
        self.try_process_inplace(buf)
    }

    #[inline]
    fn process_inplace_validated(&mut self, buf: &mut [f64]) -> Result<(), ProcessError> {
        match &mut self.engine {
            ConvolverEngine::Direct(engine) => {
                engine.process_inplace(buf);
                Ok(())
            }
            ConvolverEngine::OverlapSave(engine) => {
                engine.process_inplace(buf);
                Ok(())
            }
            ConvolverEngine::AdaptiveOverlapSave(engine) => {
                engine.process_inplace(buf);
                Ok(())
            }
            ConvolverEngine::Partitioned(engine) => engine.process_inplace(buf),
        }
    }

    /// Process with one convolution kernel and a complementary dry/wet ramp.
    ///
    /// Existing engine scratch preserves the dry samples, so activation and
    /// disable fades add no allocation and require no second kernel.
    #[inline]
    pub fn process_inplace_with_wet_ramp(
        &mut self,
        buf: &mut [f64],
        start_frame: usize,
        total_frames: usize,
        fade_in: bool,
    ) -> Result<(), ProcessError> {
        let (start_wet, target_wet) = if fade_in { (0.0, 1.0) } else { (1.0, 0.0) };
        self.try_process_inplace_with_wet_transition(
            buf,
            start_frame,
            total_frames,
            start_wet,
            target_wet,
        )
    }

    /// Checked in-place wet-ramp entry point.
    pub fn try_process_inplace_with_wet_ramp(
        &mut self,
        buf: &mut [f64],
        start_frame: usize,
        total_frames: usize,
        fade_in: bool,
    ) -> Result<(), ProcessError> {
        let (start_wet, target_wet) = if fade_in { (0.0, 1.0) } else { (1.0, 0.0) };
        self.try_process_inplace_with_wet_transition(
            buf,
            start_frame,
            total_frames,
            start_wet,
            target_wet,
        )
    }

    pub(crate) fn try_process_inplace_with_wet_transition(
        &mut self,
        buf: &mut [f64],
        start_frame: usize,
        total_frames: usize,
        start_wet: f64,
        target_wet: f64,
    ) -> Result<(), ProcessError> {
        AudioBlockRef::new(buf, self.channels())?;
        self.process_inplace_with_wet_transition_validated(
            buf,
            start_frame,
            total_frames,
            start_wet,
            target_wet,
        )
    }

    #[inline]
    fn process_inplace_with_wet_transition_validated(
        &mut self,
        buf: &mut [f64],
        start_frame: usize,
        total_frames: usize,
        start_wet: f64,
        target_wet: f64,
    ) -> Result<(), ProcessError> {
        if total_frames == 0 {
            return self.process_inplace_validated(buf);
        }
        match &mut self.engine {
            ConvolverEngine::Direct(engine) => {
                engine.process_inplace_with_wet_transition(
                    buf,
                    start_frame,
                    total_frames,
                    start_wet,
                    target_wet,
                );
                Ok(())
            }
            ConvolverEngine::OverlapSave(engine) => {
                engine.process_inplace_with_wet_transition(
                    buf,
                    start_frame,
                    total_frames,
                    start_wet,
                    target_wet,
                );
                Ok(())
            }
            ConvolverEngine::AdaptiveOverlapSave(engine) => {
                engine.process_inplace_with_wet_transition(
                    buf,
                    start_frame,
                    total_frames,
                    start_wet,
                    target_wet,
                );
                Ok(())
            }
            ConvolverEngine::Partitioned(engine) => engine.process_inplace_with_wet_transition(
                buf,
                start_frame,
                total_frames,
                start_wet,
                target_wet,
            ),
        }
    }

    /// Checked in-place processing entry point.
    pub fn try_process_inplace(&mut self, buf: &mut [f64]) -> Result<(), ProcessError> {
        AudioBlockRef::new(buf, self.channels())?;
        self.process_inplace_validated(buf)
    }
}

/// Classic overlap-save convolver used directly for short IRs and as the
/// zero-latency head path for the partitioned engine.
///
/// The convolved signal is real-valued, so the engine uses `realfft` rather
/// than a full complex transform whose imaginary half would be identically
/// zero. This matches [`PartitionedConvolver`] and halves both the spectral
/// storage (`fft_size / 2 + 1` bins) and the per-block transform cost.
#[derive(Clone)]
struct OverlapSaveConvolver {
    fft_size: usize,
    impulse_response_fft: Vec<Vec<Complex<f64>>>, // one half-spectrum per channel
    overlap_buffers: Vec<Vec<f64>>,               // overlap buffer per channel
    channels: usize,
    ir_len: usize,
    // Cached real-FFT plans to avoid recreating on each process call
    fft_forward: Arc<dyn RealToComplex<f64>>,
    fft_inverse: Arc<dyn ComplexToReal<f64>>,
    workspace: OverlapSaveWorkspace,
}

/// Shares one input-history buffer between short- and full-size FFT plans.
///
/// The shorter transform is used only when it can process the whole caller
/// block in one overlap-save chunk. Larger blocks use the default transform.
#[derive(Clone)]
struct AdaptiveOverlapSaveConvolver {
    channels: usize,
    ir_len: usize,
    overlap_buffers: Vec<Vec<f64>>,
    impulse_response_fft: Vec<Vec<Complex<f64>>>,
    small: OverlapSavePlan,
    large: OverlapSavePlan,
    workspace: OverlapSaveWorkspace,
}

#[derive(Clone)]
struct OverlapSavePlan {
    fft_size: usize,
    spectrum_size: usize,
    fft_scratch_len: usize,
    // The smaller zero-padded plan reuses every other bin of the large IR spectrum.
    impulse_response_spectrum_stride: usize,
    fft_forward: Arc<dyn RealToComplex<f64>>,
    fft_inverse: Arc<dyn ComplexToReal<f64>>,
}

struct OverlapSaveConvolverParts {
    plan: OverlapSavePlan,
    overlap_buffers: Vec<Vec<f64>>,
    workspace: OverlapSaveWorkspace,
    impulse_response_fft: Vec<Vec<Complex<f64>>>,
}

#[derive(Clone)]
struct OverlapSaveWorkspace {
    scratch_real: Vec<f64>,
    scratch_spectrum: Vec<Complex<f64>>,
    fft_scratch: Vec<Complex<f64>>,
}

impl OverlapSaveConvolver {
    fn new(ir_data: &[f64], channels: usize) -> Self {
        let ir_len_per_ch = ir_data.len() / channels;
        let fft_size = Self::fft_size_for_ir(ir_len_per_ch);

        Self::with_fft_size(ir_data, channels, fft_size)
    }

    fn fft_size_for_ir(ir_len: usize) -> usize {
        let mut fft_size = 1;
        while fft_size < (ir_len * 2) {
            fft_size <<= 1;
        }
        fft_size
    }

    fn fft_plans(fft_size: usize) -> (Arc<dyn RealToComplex<f64>>, Arc<dyn ComplexToReal<f64>>) {
        let mut planner = RealFftPlanner::<f64>::new();
        (
            planner.plan_fft_forward(fft_size),
            planner.plan_fft_inverse(fft_size),
        )
    }

    fn with_fft_size(ir_data: &[f64], channels: usize, fft_size: usize) -> Self {
        let ir_len_per_ch = ir_data.len() / channels;
        debug_assert!(fft_size >= ir_len_per_ch);

        let (fft_forward, fft_inverse) = Self::fft_plans(fft_size);
        let spectrum_size = fft_forward.complex_len();

        let mut ir_ffts = Vec::with_capacity(channels);
        let mut overlap_bufs = Vec::with_capacity(channels);
        let mut scratch_real = vec![0.0; fft_size];
        let mut fft_scratch = vec![
            Complex::new(0.0, 0.0);
            fft_forward
                .get_scratch_len()
                .max(fft_inverse.get_scratch_len())
        ];

        for channel in 0..channels {
            let mut spectrum = vec![Complex::new(0.0, 0.0); spectrum_size];
            scratch_real.fill(0.0);
            for frame in 0..ir_len_per_ch {
                scratch_real[frame] = ir_data[frame * channels + channel];
            }
            let _ = fft_forward.process_with_scratch(
                &mut scratch_real,
                &mut spectrum,
                &mut fft_scratch,
            );
            ir_ffts.push(spectrum);
            overlap_bufs.push(vec![0.0; ir_len_per_ch - 1]);
        }

        let scratch_spectrum = vec![Complex::new(0.0, 0.0); spectrum_size];

        Self {
            fft_size,
            impulse_response_fft: ir_ffts,
            overlap_buffers: overlap_bufs,
            channels,
            ir_len: ir_len_per_ch,
            fft_forward,
            fft_inverse,
            workspace: OverlapSaveWorkspace {
                scratch_real,
                scratch_spectrum,
                fft_scratch,
            },
        }
    }

    fn new_head_with_shared_plans(
        ir_data: &[f64],
        channels: usize,
        head_frames: usize,
        fft_size: usize,
        fft_forward: Arc<dyn RealToComplex<f64>>,
        fft_inverse: Arc<dyn ComplexToReal<f64>>,
        workspace: &mut OverlapSaveWorkspace,
    ) -> Self {
        let ir_len = ir_data.len() / channels;
        let active_head_frames = ir_len.min(head_frames);
        let spectrum_size = fft_forward.complex_len();
        debug_assert!(workspace.scratch_real.len() >= fft_size);
        debug_assert!(workspace.fft_scratch.len() >= fft_forward.get_scratch_len());

        let mut ir_ffts = Vec::with_capacity(channels);
        let mut overlap_bufs = Vec::with_capacity(channels);

        for channel in 0..channels {
            let mut spectrum = vec![Complex::new(0.0, 0.0); spectrum_size];
            workspace.scratch_real[..fft_size].fill(0.0);
            for frame in 0..active_head_frames {
                workspace.scratch_real[frame] = ir_data[frame * channels + channel];
            }
            let _ = fft_forward.process_with_scratch(
                &mut workspace.scratch_real[..fft_size],
                &mut spectrum,
                &mut workspace.fft_scratch[..fft_forward.get_scratch_len()],
            );
            ir_ffts.push(spectrum);
            overlap_bufs.push(vec![0.0; head_frames - 1]);
        }

        Self {
            fft_size,
            impulse_response_fft: ir_ffts,
            overlap_buffers: overlap_bufs,
            channels,
            ir_len: head_frames,
            fft_forward,
            fft_inverse,
            workspace: OverlapSaveWorkspace {
                scratch_real: Vec::new(),
                scratch_spectrum: Vec::new(),
                fft_scratch: Vec::new(),
            },
        }
    }

    fn ir_length(&self) -> usize {
        self.ir_len
    }

    fn fft_size(&self) -> usize {
        self.fft_size
    }

    fn reset(&mut self) {
        for overlap in &mut self.overlap_buffers {
            overlap.fill(0.0);
        }
    }

    #[inline]
    #[allow(clippy::too_many_arguments)]
    fn prepare_channel_chunk(
        scratch: &mut [f64],
        overlap: &[f64],
        input: &[f64],
        channels: usize,
        channel: usize,
        processed_frames: usize,
        chunk_len: usize,
        ir_len: usize,
    ) {
        scratch[..ir_len - 1].copy_from_slice(&overlap[..ir_len - 1]);

        for i in 0..chunk_len {
            scratch[i + ir_len - 1] = input[(processed_frames + i) * channels + channel];
        }
        scratch[ir_len - 1 + chunk_len..].fill(0.0);
    }

    #[inline]
    fn update_channel_overlap(
        overlap: &mut [f64],
        input: &[f64],
        channels: usize,
        channel: usize,
        processed_frames: usize,
        chunk_len: usize,
        ir_len: usize,
    ) {
        if chunk_len >= ir_len - 1 {
            for i in 0..ir_len - 1 {
                overlap[i] =
                    input[(processed_frames + chunk_len - (ir_len - 1) + i) * channels + channel];
            }
        } else {
            let shift = chunk_len;
            let keep = ir_len - 1 - shift;
            overlap.copy_within(shift..shift + keep, 0);
            for i in 0..shift {
                overlap[keep + i] = input[(processed_frames + i) * channels + channel];
            }
        }
    }

    #[inline]
    #[allow(clippy::too_many_arguments)]
    fn write_channel_output(
        scratch: &[f64],
        output: &mut [f64],
        channels: usize,
        channel: usize,
        processed_frames: usize,
        chunk_len: usize,
        ir_len: usize,
        inv_n: f64,
    ) {
        for i in 0..chunk_len {
            output[(processed_frames + i) * channels + channel] = scratch[i + ir_len - 1] * inv_n;
        }
    }

    /// Forward real FFT, spectral multiply, inverse real FFT, all in place over
    /// the preallocated `scratch_real` / `scratch_spectrum` pair.
    ///
    /// The buffer lengths are fixed at construction to exactly what the plans
    /// require, so `realfft`'s length checks cannot fail; a violated invariant
    /// would be a bug in this module rather than a runtime condition, and the
    /// callback has no way to recover from it. Debug builds assert the
    /// invariant; release builds leave the block untransformed rather than
    /// panicking on the audio thread.
    #[inline]
    fn process_channel_chunk_fft_with_workspace(
        fft_size: usize,
        fft_forward: &dyn RealToComplex<f64>,
        fft_inverse: &dyn ComplexToReal<f64>,
        ir_fft: &[Complex<f64>],
        workspace: &mut OverlapSaveWorkspace,
    ) {
        let spectrum_size = fft_forward.complex_len();
        debug_assert!(workspace.scratch_real.len() >= fft_size);
        debug_assert!(workspace.scratch_spectrum.len() >= spectrum_size);

        if fft_forward
            .process_with_scratch(
                &mut workspace.scratch_real[..fft_size],
                &mut workspace.scratch_spectrum[..spectrum_size],
                &mut workspace.fft_scratch,
            )
            .is_err()
        {
            return;
        }

        multiply_spectrum_in_place(&mut workspace.scratch_spectrum[..spectrum_size], ir_fft, 1);

        let _ = fft_inverse.process_with_scratch(
            &mut workspace.scratch_spectrum[..spectrum_size],
            &mut workspace.scratch_real[..fft_size],
            &mut workspace.fft_scratch,
        );
    }

    #[inline]
    fn process_into(&mut self, input: &[f64], output: &mut [f64]) {
        let Self {
            fft_size,
            impulse_response_fft,
            overlap_buffers,
            channels,
            ir_len,
            fft_forward,
            fft_inverse,
            workspace,
        } = self;
        Self::process_into_parts(
            *fft_size,
            *channels,
            *ir_len,
            impulse_response_fft,
            overlap_buffers,
            fft_forward.as_ref(),
            fft_inverse.as_ref(),
            workspace,
            input,
            output,
        );
    }

    #[inline]
    fn process_into_with_workspace(
        &mut self,
        input: &[f64],
        output: &mut [f64],
        workspace: &mut OverlapSaveWorkspace,
    ) {
        Self::process_into_parts(
            self.fft_size,
            self.channels,
            self.ir_len,
            &self.impulse_response_fft,
            &mut self.overlap_buffers,
            self.fft_forward.as_ref(),
            self.fft_inverse.as_ref(),
            workspace,
            input,
            output,
        );
    }

    #[inline]
    #[allow(clippy::too_many_arguments)]
    fn process_into_parts(
        fft_size: usize,
        channels: usize,
        ir_len: usize,
        impulse_response_fft: &[Vec<Complex<f64>>],
        overlap_buffers: &mut [Vec<f64>],
        fft_forward: &dyn RealToComplex<f64>,
        fft_inverse: &dyn ComplexToReal<f64>,
        workspace: &mut OverlapSaveWorkspace,
        input: &[f64],
        output: &mut [f64],
    ) {
        debug_assert_eq!(input.len(), output.len());

        let total_frames = input.len() / channels;
        let step_size = fft_size - ir_len + 1;
        let inv_n = 1.0 / fft_size as f64;

        // `total_frames` intentionally ignores an incomplete trailing frame.
        // Keep that remainder deterministic without clearing the whole buffer.
        output[total_frames * channels..].fill(0.0);

        for ch in 0..channels {
            let mut processed_frames = 0;

            while processed_frames < total_frames {
                let chunk_len = std::cmp::min(step_size, total_frames - processed_frames);

                Self::prepare_channel_chunk(
                    &mut workspace.scratch_real[..fft_size],
                    &overlap_buffers[ch],
                    input,
                    channels,
                    ch,
                    processed_frames,
                    chunk_len,
                    ir_len,
                );
                Self::process_channel_chunk_fft_with_workspace(
                    fft_size,
                    fft_forward,
                    fft_inverse,
                    &impulse_response_fft[ch],
                    workspace,
                );
                Self::write_channel_output(
                    &workspace.scratch_real[..fft_size],
                    output,
                    channels,
                    ch,
                    processed_frames,
                    chunk_len,
                    ir_len,
                    inv_n,
                );

                Self::update_channel_overlap(
                    &mut overlap_buffers[ch],
                    input,
                    channels,
                    ch,
                    processed_frames,
                    chunk_len,
                    ir_len,
                );

                processed_frames += chunk_len;
            }
        }
    }

    #[inline]
    fn process_inplace(&mut self, buf: &mut [f64]) {
        // Each channel is convolved and written back in one pass. The overlap
        // history must be captured from the original input before any sample
        // is overwritten by the convolved output.

        let channels = self.channels;
        let total_frames = buf.len() / channels;
        let fft_size = self.fft_size;
        let ir_len = self.ir_len;
        let step_size = fft_size - ir_len + 1;
        let inv_n = 1.0 / fft_size as f64;

        for ch in 0..channels {
            let mut processed_frames = 0;

            while processed_frames < total_frames {
                let chunk_len = std::cmp::min(step_size, total_frames - processed_frames);

                Self::prepare_channel_chunk(
                    &mut self.workspace.scratch_real[..fft_size],
                    &self.overlap_buffers[ch],
                    buf,
                    channels,
                    ch,
                    processed_frames,
                    chunk_len,
                    ir_len,
                );
                Self::process_channel_chunk_fft_with_workspace(
                    fft_size,
                    self.fft_forward.as_ref(),
                    self.fft_inverse.as_ref(),
                    &self.impulse_response_fft[ch],
                    &mut self.workspace,
                );

                // Save the original input for the overlap BEFORE writing
                // output: the next chunk needs the input history, not the
                // convolved result.
                Self::update_channel_overlap(
                    &mut self.overlap_buffers[ch],
                    buf,
                    channels,
                    ch,
                    processed_frames,
                    chunk_len,
                    ir_len,
                );

                Self::write_channel_output(
                    &self.workspace.scratch_real[..fft_size],
                    buf,
                    channels,
                    ch,
                    processed_frames,
                    chunk_len,
                    ir_len,
                    inv_n,
                );

                processed_frames += chunk_len;
            }
        }
    }

    #[inline]
    fn process_inplace_with_wet_transition(
        &mut self,
        buf: &mut [f64],
        start_frame: usize,
        total_frames: usize,
        start_wet: f64,
        target_wet: f64,
    ) {
        let channels = self.channels;
        let total = buf.len() / channels;
        let fft_size = self.fft_size;
        let ir_len = self.ir_len;
        let step_size = fft_size - ir_len + 1;
        let inv_n = 1.0 / fft_size as f64;

        for ch in 0..channels {
            let mut processed_frames = 0;
            while processed_frames < total {
                let chunk_len = std::cmp::min(step_size, total - processed_frames);
                Self::prepare_channel_chunk(
                    &mut self.workspace.scratch_real[..fft_size],
                    &self.overlap_buffers[ch],
                    buf,
                    channels,
                    ch,
                    processed_frames,
                    chunk_len,
                    ir_len,
                );
                Self::process_channel_chunk_fft_with_workspace(
                    fft_size,
                    self.fft_forward.as_ref(),
                    self.fft_inverse.as_ref(),
                    &self.impulse_response_fft[ch],
                    &mut self.workspace,
                );
                // The overlap must see the original input, before any sample
                // is replaced by the mixed output.
                Self::update_channel_overlap(
                    &mut self.overlap_buffers[ch],
                    buf,
                    channels,
                    ch,
                    processed_frames,
                    chunk_len,
                    ir_len,
                );
                for i in 0..chunk_len {
                    let frame = start_frame.saturating_add(processed_frames + i);
                    let wet = transition_weight(frame, total_frames, start_wet, target_wet);
                    let index = (processed_frames + i) * channels + ch;
                    let dry = buf[index];
                    let filtered = self.workspace.scratch_real[i + ir_len - 1] * inv_n;
                    buf[index] = dry.mul_add(1.0 - wet, filtered * wet);
                }
                processed_frames += chunk_len;
            }
        }
    }
}

impl OverlapSavePlan {
    fn new(fft_size: usize, impulse_response_spectrum_stride: usize) -> Self {
        let (fft_forward, fft_inverse) = OverlapSaveConvolver::fft_plans(fft_size);

        Self {
            fft_size,
            spectrum_size: fft_forward.complex_len(),
            fft_scratch_len: fft_forward
                .get_scratch_len()
                .max(fft_inverse.get_scratch_len()),
            impulse_response_spectrum_stride,
            fft_forward,
            fft_inverse,
        }
    }

    fn from_convolver(
        engine: OverlapSaveConvolver,
        impulse_response_spectrum_stride: usize,
    ) -> OverlapSaveConvolverParts {
        let OverlapSaveConvolver {
            fft_size,
            impulse_response_fft,
            overlap_buffers,
            channels: _,
            ir_len: _,
            fft_forward,
            fft_inverse,
            workspace,
        } = engine;

        OverlapSaveConvolverParts {
            plan: Self {
                fft_size,
                spectrum_size: fft_forward.complex_len(),
                fft_scratch_len: workspace.fft_scratch.len(),
                impulse_response_spectrum_stride,
                fft_forward,
                fft_inverse,
            },
            overlap_buffers,
            workspace,
            impulse_response_fft,
        }
    }

    #[inline]
    fn process_channel_chunk(
        &self,
        impulse_response_fft: &[Complex<f64>],
        workspace: &mut OverlapSaveWorkspace,
    ) {
        debug_assert!(workspace.scratch_real.len() >= self.fft_size);
        debug_assert!(workspace.scratch_spectrum.len() >= self.spectrum_size);
        debug_assert!(workspace.fft_scratch.len() >= self.fft_scratch_len);
        debug_assert_eq!(
            impulse_response_fft
                .len()
                .div_ceil(self.impulse_response_spectrum_stride),
            self.spectrum_size
        );

        if self
            .fft_forward
            .process_with_scratch(
                &mut workspace.scratch_real[..self.fft_size],
                &mut workspace.scratch_spectrum[..self.spectrum_size],
                &mut workspace.fft_scratch[..self.fft_scratch_len],
            )
            .is_err()
        {
            return;
        }

        multiply_spectrum_in_place(
            &mut workspace.scratch_spectrum[..self.spectrum_size],
            impulse_response_fft,
            self.impulse_response_spectrum_stride,
        );
        let _ = self.fft_inverse.process_with_scratch(
            &mut workspace.scratch_spectrum[..self.spectrum_size],
            &mut workspace.scratch_real[..self.fft_size],
            &mut workspace.fft_scratch[..self.fft_scratch_len],
        );
    }
}

impl AdaptiveOverlapSaveConvolver {
    fn new(ir_data: &[f64], channels: usize) -> Self {
        let ir_len = ir_data.len() / channels;
        let OverlapSaveConvolverParts {
            plan: large,
            overlap_buffers,
            workspace,
            impulse_response_fft,
        } = OverlapSavePlan::from_convolver(OverlapSaveConvolver::new(ir_data, channels), 1);
        let small = OverlapSavePlan::new(ADAPTIVE_OVERLAP_SAVE_SMALL_FFT_SIZE, 2);

        Self {
            channels,
            ir_len,
            overlap_buffers,
            impulse_response_fft,
            small,
            large,
            workspace,
        }
    }

    fn ir_length(&self) -> usize {
        self.ir_len
    }

    fn channels(&self) -> usize {
        self.channels
    }

    fn fft_size(&self) -> usize {
        self.large.fft_size
    }

    fn reset(&mut self) {
        for overlap in &mut self.overlap_buffers {
            overlap.fill(0.0);
        }
    }

    fn selected_plan_is_small(&self, frames: usize) -> bool {
        frames <= self.small.fft_size - self.ir_len + 1
    }

    #[inline]
    fn process_into(&mut self, input: &[f64], output: &mut [f64]) {
        debug_assert_eq!(input.len(), output.len());
        let total_frames = input.len() / self.channels;
        let use_small = self.selected_plan_is_small(total_frames);
        let plan = if use_small { &self.small } else { &self.large };
        let step_size = plan.fft_size - self.ir_len + 1;
        let inv_n = 1.0 / plan.fft_size as f64;
        let fft_size = plan.fft_size;
        let ir_len = self.ir_len;
        let channels = self.channels;
        let workspace = &mut self.workspace;
        let impulse_response_fft = &self.impulse_response_fft;
        output[total_frames * self.channels..].fill(0.0);

        for (channel, overlap) in self.overlap_buffers.iter_mut().enumerate() {
            let mut processed_frames = 0;
            while processed_frames < total_frames {
                let chunk_len = step_size.min(total_frames - processed_frames);
                OverlapSaveConvolver::prepare_channel_chunk(
                    &mut workspace.scratch_real[..fft_size],
                    overlap,
                    input,
                    channels,
                    channel,
                    processed_frames,
                    chunk_len,
                    ir_len,
                );
                plan.process_channel_chunk(&impulse_response_fft[channel], workspace);
                OverlapSaveConvolver::write_channel_output(
                    &workspace.scratch_real[..fft_size],
                    output,
                    channels,
                    channel,
                    processed_frames,
                    chunk_len,
                    ir_len,
                    inv_n,
                );
                OverlapSaveConvolver::update_channel_overlap(
                    overlap,
                    input,
                    channels,
                    channel,
                    processed_frames,
                    chunk_len,
                    ir_len,
                );
                processed_frames += chunk_len;
            }
        }
    }

    #[inline]
    fn process_inplace(&mut self, buffer: &mut [f64]) {
        let total_frames = buffer.len() / self.channels;
        let use_small = self.selected_plan_is_small(total_frames);
        let plan = if use_small { &self.small } else { &self.large };
        let step_size = plan.fft_size - self.ir_len + 1;
        let inv_n = 1.0 / plan.fft_size as f64;
        let fft_size = plan.fft_size;
        let ir_len = self.ir_len;
        let channels = self.channels;
        let workspace = &mut self.workspace;
        let impulse_response_fft = &self.impulse_response_fft;

        for (channel, overlap) in self.overlap_buffers.iter_mut().enumerate() {
            let mut processed_frames = 0;
            while processed_frames < total_frames {
                let chunk_len = step_size.min(total_frames - processed_frames);
                OverlapSaveConvolver::prepare_channel_chunk(
                    &mut workspace.scratch_real[..fft_size],
                    overlap,
                    buffer,
                    channels,
                    channel,
                    processed_frames,
                    chunk_len,
                    ir_len,
                );
                plan.process_channel_chunk(&impulse_response_fft[channel], workspace);
                OverlapSaveConvolver::update_channel_overlap(
                    overlap,
                    buffer,
                    channels,
                    channel,
                    processed_frames,
                    chunk_len,
                    ir_len,
                );
                OverlapSaveConvolver::write_channel_output(
                    &workspace.scratch_real[..fft_size],
                    buffer,
                    channels,
                    channel,
                    processed_frames,
                    chunk_len,
                    ir_len,
                    inv_n,
                );
                processed_frames += chunk_len;
            }
        }
    }

    #[inline]
    fn process_inplace_with_wet_transition(
        &mut self,
        buffer: &mut [f64],
        start_frame: usize,
        total_frames: usize,
        start_wet: f64,
        target_wet: f64,
    ) {
        let total = buffer.len() / self.channels;
        let use_small = self.selected_plan_is_small(total);
        let plan = if use_small { &self.small } else { &self.large };
        let step_size = plan.fft_size - self.ir_len + 1;
        let inv_n = 1.0 / plan.fft_size as f64;
        let fft_size = plan.fft_size;
        let ir_len = self.ir_len;
        let channels = self.channels;
        let workspace = &mut self.workspace;
        let impulse_response_fft = &self.impulse_response_fft;

        for (channel, overlap) in self.overlap_buffers.iter_mut().enumerate() {
            let mut processed_frames = 0;
            while processed_frames < total {
                let chunk_len = step_size.min(total - processed_frames);
                OverlapSaveConvolver::prepare_channel_chunk(
                    &mut workspace.scratch_real[..fft_size],
                    overlap,
                    buffer,
                    channels,
                    channel,
                    processed_frames,
                    chunk_len,
                    ir_len,
                );
                plan.process_channel_chunk(&impulse_response_fft[channel], workspace);
                OverlapSaveConvolver::update_channel_overlap(
                    overlap,
                    buffer,
                    channels,
                    channel,
                    processed_frames,
                    chunk_len,
                    ir_len,
                );

                for sample in 0..chunk_len {
                    let frame = start_frame.saturating_add(processed_frames + sample);
                    let wet = transition_weight(frame, total_frames, start_wet, target_wet);
                    let index = (processed_frames + sample) * channels + channel;
                    let dry = buffer[index];
                    let filtered = workspace.scratch_real[sample + ir_len - 1] * inv_n;
                    buffer[index] = dry.mul_add(1.0 - wet, filtered * wet);
                }
                processed_frames += chunk_len;
            }
        }
    }
}

/// Stateful direct FIR kernel used for very short impulse responses.
///
/// Each channel owns a power-of-two ring for prior input samples. Its size is
/// bounded by the short-FIR threshold and all processing remains allocation-free.
#[derive(Clone)]
struct DirectConvolver {
    channels: usize,
    ir_len: usize,
    fft_size: usize,
    impulse_responses: Vec<Vec<f64>>,
    input_history: Vec<Vec<f64>>,
    history_cursors: Vec<usize>,
    history_mask: usize,
}

impl DirectConvolver {
    fn new(ir_data: &[f64], channels: usize, ir_len: usize) -> Self {
        let history_capacity = (ir_len - 1).max(1).next_power_of_two();
        let mut impulse_responses = Vec::with_capacity(channels);
        let mut input_history = Vec::with_capacity(channels);

        for channel in 0..channels {
            let impulse_response = (0..ir_len)
                .map(|tap| ir_data[tap * channels + channel])
                .collect();
            impulse_responses.push(impulse_response);
            input_history.push(vec![0.0; history_capacity]);
        }

        Self {
            channels,
            ir_len,
            fft_size: (ir_len * 2).next_power_of_two(),
            impulse_responses,
            input_history,
            history_cursors: vec![0; channels],
            history_mask: history_capacity - 1,
        }
    }

    fn reset(&mut self) {
        for history in &mut self.input_history {
            history.fill(0.0);
        }
        self.history_cursors.fill(0);
    }

    #[inline]
    fn process_sample(&mut self, channel: usize, current: f64) -> f64 {
        let impulse_response = &self.impulse_responses[channel];
        let history = &mut self.input_history[channel];
        let cursor = self.history_cursors[channel];
        let mut output = current * impulse_response[0];

        for (tap, &coefficient) in impulse_response.iter().enumerate().skip(1) {
            let history_index = cursor.wrapping_sub(tap) & self.history_mask;
            output += history[history_index] * coefficient;
        }

        if impulse_response.len() > 1 {
            history[cursor] = current;
            self.history_cursors[channel] = cursor.wrapping_add(1) & self.history_mask;
        }

        output
    }

    #[inline]
    fn process_into(&mut self, input: &[f64], output: &mut [f64]) {
        let total_frames = input.len() / self.channels;
        for channel in 0..self.channels {
            for frame in 0..total_frames {
                let index = frame * self.channels + channel;
                output[index] = self.process_sample(channel, input[index]);
            }
        }
    }

    #[inline]
    fn process_inplace(&mut self, buf: &mut [f64]) {
        let total_frames = buf.len() / self.channels;
        for channel in 0..self.channels {
            for frame in 0..total_frames {
                let index = frame * self.channels + channel;
                let current = buf[index];
                buf[index] = self.process_sample(channel, current);
            }
        }
    }

    #[inline]
    fn process_inplace_with_wet_transition(
        &mut self,
        buf: &mut [f64],
        start_frame: usize,
        total_frames: usize,
        start_wet: f64,
        target_wet: f64,
    ) {
        let total = buf.len() / self.channels;
        for channel in 0..self.channels {
            for frame_offset in 0..total {
                let index = frame_offset * self.channels + channel;
                let dry = buf[index];
                let filtered = self.process_sample(channel, dry);
                let frame = start_frame.saturating_add(frame_offset);
                let wet = transition_weight(frame, total_frames, start_wet, target_wet);
                buf[index] = dry.mul_add(1.0 - wet, filtered * wet);
            }
        }
    }
}

/// Base partitions with a time-distributed tail and an optional larger late tier.
///
/// # Lazy history invalidation
///
/// [`Self::reset`] runs inside the audio callback, reached from the pipeline's
/// `REQUEST_RESET`. Clearing `input_history_ffts` there would be work
/// proportional to IR length — tens of megabytes for a million-frame stereo IR,
/// in one block — which is the unbounded hot-path work the crate's realtime
/// rules forbid, and the reason this engine spreads its tail work in quanta to
/// begin with.
///
/// So reset does not clear the history. It drops `history_valid_slots` to 0, and
/// the two sites that read history skip any slot at or above that watermark.
/// Commits raise it one slot at a time, so it saturates after one full period
/// and the check then costs one comparison per quantum.
///
/// The output is bit-identical to clearing. A skipped slot would have
/// contributed `input * ir` with `input == 0`, i.e. `±0.0` added to each
/// accumulator lane; adding `±0.0` leaves every value unchanged, and the
/// accumulator is only ever seeded with `+0.0`, so it can never hold `-0.0`
/// where the sign of the addend would matter.
#[derive(Clone)]
struct PartitionedConvolver {
    channels: usize,
    ir_len: usize,
    partition_size: usize,
    fft_size: usize,
    tail_partitions: usize,
    head: OverlapSaveConvolver,
    late_tail: Option<LateTail>,
    channel_states: Vec<PartitionedChannelState>,
    fft_forward: Arc<dyn RealToComplex<f64>>,
    fft_inverse: Arc<dyn ComplexToReal<f64>>,
    workspace: OverlapSaveWorkspace,
    block_pos: usize,
    history_cursor: usize,
    inv_fft_size: f64,
    inplace_scratch: Vec<f64>,
    // Time-distributed tail accumulation: partitions 1..tail_partitions for the
    // upcoming boundary are accumulated incrementally while the current input
    // block fills, so the boundary callback only carries the newest-partition
    // pass plus the two FFTs. One quantum = one partition on one channel.
    spread_quanta_done: usize,
    spread_quanta_total: usize,
    // Bresenham accumulator: add `spread_quanta_total` per frame and emit a
    // quantum whenever the accumulated error reaches `partition_size`.
    spread_schedule_error: usize,
    // Direct cursors preserve partition-major quantum order without divisions
    // or modulo in `run_spread_quantum`.
    spread_channel: usize,
    spread_partition: usize,
    spread_history_slot: usize,
    /// History slots holding input committed since the last reset.
    ///
    /// Slots are committed in cursor order from 0, and [`Self::reset`] returns
    /// the cursor to 0, so slot `i` holds post-reset input exactly while
    /// `i < history_valid_slots`. Everything at or above the watermark is
    /// logically silent and is skipped rather than read.
    ///
    /// This is what keeps `reset` O(1) instead of O(IR): see the type-level
    /// note on lazy history invalidation.
    history_valid_slots: usize,
}

#[derive(Clone)]
struct PartitionedChannelState {
    tail_ir_ffts: Vec<Complex<f64>>,
    input_history_ffts: Vec<Complex<f64>>,
    input_block: Vec<f64>,
    tail_output_block: Vec<f64>,
    tail_overlap: Vec<f64>,
    // Persistent spectral accumulator fed by the spread quanta between
    // partition boundaries and consumed by the boundary inverse FFT.
    tail_accum_spectrum: Vec<Complex<f64>>,
}

impl PartitionedConvolver {
    fn new(ir_data: &[f64], channels: usize) -> Result<Self, ProcessError> {
        let ir_len = ir_data.len() / channels;
        // Smaller rings did not repay the extra FFT cost at small callbacks.
        // Six-channel trials improved CPU but failed the callback maximum gate;
        // keep those on the uniform engine until that schedule is established.
        let late_tail = if channels == 2 && ir_len >= late::MIN_IR_FRAMES {
            Some(LateTail::new(ir_data, channels)?)
        } else {
            None
        };
        let early_len = if late_tail.is_some() {
            late::IR_OFFSET
        } else {
            ir_len
        };
        let partition_size = PARTITIONED_CONVOLUTION_PARTITION_SIZE;
        let fft_size = partition_size * 2;
        let tail_partitions = early_len
            .saturating_sub(partition_size)
            .div_ceil(partition_size);

        let mut planner = RealFftPlanner::<f64>::new();
        let fft_forward = planner.plan_fft_forward(fft_size);
        let fft_inverse = planner.plan_fft_inverse(fft_size);
        let spectrum_size = fft_forward.complex_len();
        let mut workspace = OverlapSaveWorkspace {
            scratch_real: vec![0.0; fft_size],
            scratch_spectrum: vec![Complex::new(0.0, 0.0); spectrum_size],
            fft_scratch: vec![
                Complex::new(0.0, 0.0);
                fft_forward
                    .get_scratch_len()
                    .max(fft_inverse.get_scratch_len())
            ],
        };

        let head = OverlapSaveConvolver::new_head_with_shared_plans(
            ir_data,
            channels,
            partition_size,
            fft_size,
            Arc::clone(&fft_forward),
            Arc::clone(&fft_inverse),
            &mut workspace,
        );
        let mut channel_states = Vec::with_capacity(channels);

        for channel in 0..channels {
            let mut tail_ir_ffts = vec![Complex::new(0.0, 0.0); tail_partitions * spectrum_size];

            for partition in 0..tail_partitions {
                let start_frame = partition_size * (partition + 1);
                let frames = early_len.saturating_sub(start_frame).min(partition_size);
                workspace.scratch_real.fill(0.0);
                let spectrum_start = partition * spectrum_size;
                let spectrum_end = spectrum_start + spectrum_size;

                for frame in 0..frames {
                    workspace.scratch_real[frame] =
                        ir_data[(start_frame + frame) * channels + channel];
                }

                fft_forward
                    .process_with_scratch(
                        &mut workspace.scratch_real,
                        &mut tail_ir_ffts[spectrum_start..spectrum_end],
                        &mut workspace.fft_scratch,
                    )
                    .map_err(|_| ProcessError::Backend {
                        processor: "FFTConvolver",
                        operation: "construct partition spectra",
                        message: "real FFT buffer invariant failed",
                    })?;
            }

            channel_states.push(PartitionedChannelState {
                tail_ir_ffts,
                input_history_ffts: vec![Complex::new(0.0, 0.0); tail_partitions * spectrum_size],
                input_block: vec![0.0; partition_size],
                tail_output_block: vec![0.0; partition_size],
                tail_overlap: vec![0.0; partition_size],
                tail_accum_spectrum: vec![Complex::new(0.0, 0.0); spectrum_size],
            });
        }

        // The very first boundary consumes an all-zero accumulator over all-zero
        // history, so it starts "complete"; every later period must earn its
        // quanta before the next boundary.
        let spread_quanta_total = tail_partitions.saturating_sub(1) * channels;

        Ok(Self {
            channels,
            ir_len,
            partition_size,
            fft_size,
            tail_partitions,
            head,
            late_tail,
            channel_states,
            workspace,
            fft_forward,
            fft_inverse,
            block_pos: 0,
            history_cursor: 0,
            inv_fft_size: 1.0 / fft_size as f64,
            inplace_scratch: vec![0.0; partition_size * channels],
            spread_quanta_done: spread_quanta_total,
            spread_quanta_total,
            spread_schedule_error: 0,
            spread_channel: 0,
            spread_partition: 1,
            spread_history_slot: tail_partitions.saturating_sub(1),
            // A fresh engine has committed nothing; the allocation is already
            // zeroed, so the watermark and the buffer contents agree.
            history_valid_slots: 0,
        })
    }

    fn ir_length(&self) -> usize {
        self.ir_len
    }

    fn fft_size(&self) -> usize {
        if self.late_tail.is_some() {
            2 * late::PARTITION
        } else {
            self.fft_size
        }
    }

    fn partition_size(&self) -> usize {
        self.partition_size
    }

    fn reset(&mut self) {
        self.head.reset();
        if let Some(late_tail) = &mut self.late_tail {
            late_tail.reset();
        }
        self.block_pos = 0;
        self.history_cursor = 0;
        self.workspace.scratch_real.fill(0.0);
        self.workspace.scratch_spectrum.fill(Complex::new(0.0, 0.0));
        self.spread_quanta_done = self.spread_quanta_total;
        self.spread_schedule_error = 0;
        self.spread_channel = 0;
        self.spread_partition = 1;
        self.spread_history_slot = self.tail_partitions.saturating_sub(1);

        // Invalidate the input history instead of clearing it. `input_history_ffts`
        // is the one buffer here sized by IR length — a million-frame stereo IR
        // makes it tens of MB — and this reset runs inside an audio callback, so
        // clearing it is exactly the unbounded work the crate forbids on the hot
        // path. Dropping the watermark to 0 is O(1) and bit-identical: an
        // unwritten slot is skipped, and accumulating a zero spectrum would have
        // added `±0.0` to each accumulator lane, which changes no value (the
        // accumulator always starts at `+0.0`, so it can never be `-0.0`).
        self.history_valid_slots = 0;

        for state in &mut self.channel_states {
            state.input_block.fill(0.0);
            state.tail_output_block.fill(0.0);
            state.tail_overlap.fill(0.0);
            state.tail_accum_spectrum.fill(Complex::new(0.0, 0.0));
        }
    }

    #[inline]
    fn process_into(&mut self, input: &[f64], output: &mut [f64]) -> Result<(), ProcessError> {
        debug_assert_eq!(input.len(), output.len());

        self.head
            .process_into_with_workspace(input, output, &mut self.workspace);
        self.add_partitioned_tail(input, output)?;
        if let Some(late_tail) = &mut self.late_tail {
            late_tail.process_into(input, output)?;
        }
        Ok(())
    }

    #[inline]
    fn process_inplace(&mut self, buf: &mut [f64]) -> Result<(), ProcessError> {
        let total_frames = buf.len() / self.channels;
        let mut processed_frames = 0;

        while processed_frames < total_frames {
            let chunk_frames = (total_frames - processed_frames).min(self.partition_size);
            let chunk_samples = chunk_frames * self.channels;
            let start = processed_frames * self.channels;
            let end = start + chunk_samples;

            self.inplace_scratch[..chunk_samples].copy_from_slice(&buf[start..end]);
            self.head.process_into_with_workspace(
                &self.inplace_scratch[..chunk_samples],
                &mut buf[start..end],
                &mut self.workspace,
            );
            self.add_partitioned_tail_from_scratch(chunk_samples, &mut buf[start..end])?;
            if let Some(late_tail) = &mut self.late_tail {
                late_tail
                    .process_into(&self.inplace_scratch[..chunk_samples], &mut buf[start..end])?;
            }

            processed_frames += chunk_frames;
        }
        Ok(())
    }

    #[inline]
    fn process_inplace_with_wet_transition(
        &mut self,
        buf: &mut [f64],
        start_frame: usize,
        total_frames: usize,
        start_wet: f64,
        target_wet: f64,
    ) -> Result<(), ProcessError> {
        let total_frames_in_block = buf.len() / self.channels;
        let mut processed_frames = 0;
        while processed_frames < total_frames_in_block {
            let chunk_frames = (total_frames_in_block - processed_frames).min(self.partition_size);
            let chunk_samples = chunk_frames * self.channels;
            let start = processed_frames * self.channels;
            let end = start + chunk_samples;
            self.inplace_scratch[..chunk_samples].copy_from_slice(&buf[start..end]);
            self.head.process_into_with_workspace(
                &self.inplace_scratch[..chunk_samples],
                &mut buf[start..end],
                &mut self.workspace,
            );
            self.add_partitioned_tail_from_scratch(chunk_samples, &mut buf[start..end])?;
            if let Some(late_tail) = &mut self.late_tail {
                late_tail
                    .process_into(&self.inplace_scratch[..chunk_samples], &mut buf[start..end])?;
            }
            for sample in 0..chunk_samples {
                let frame = start_frame.saturating_add(processed_frames + sample / self.channels);
                let wet = transition_weight(frame, total_frames, start_wet, target_wet);
                let dry = self.inplace_scratch[sample];
                buf[start + sample] = dry.mul_add(1.0 - wet, buf[start + sample] * wet);
            }
            processed_frames += chunk_frames;
        }
        Ok(())
    }

    #[inline]
    fn add_partitioned_tail(
        &mut self,
        input: &[f64],
        output: &mut [f64],
    ) -> Result<(), ProcessError> {
        let total_frames = input.len() / self.channels;

        for frame in 0..total_frames {
            if self.block_pos == 0 {
                self.prepare_tail_output_block()?;
            }

            let block_pos = self.block_pos;
            for channel in 0..self.channels {
                let sample_index = frame * self.channels + channel;
                let state = &mut self.channel_states[channel];
                output[sample_index] += state.tail_output_block[block_pos];
                state.input_block[block_pos] = input[sample_index];
            }

            self.pump_spread_quanta();
            self.advance_partition_block()?;
        }
        Ok(())
    }

    #[inline]
    fn add_partitioned_tail_from_scratch(
        &mut self,
        input_samples: usize,
        output: &mut [f64],
    ) -> Result<(), ProcessError> {
        let total_frames = input_samples / self.channels;

        for frame in 0..total_frames {
            if self.block_pos == 0 {
                self.prepare_tail_output_block()?;
            }

            let block_pos = self.block_pos;
            for channel in 0..self.channels {
                let sample_index = frame * self.channels + channel;
                let state = &mut self.channel_states[channel];
                output[sample_index] += state.tail_output_block[block_pos];
                state.input_block[block_pos] = self.inplace_scratch[sample_index];
            }

            self.pump_spread_quanta();
            self.advance_partition_block()?;
        }
        Ok(())
    }

    /// Advance the current period's spread quanta with a Bresenham schedule.
    /// This completes exactly at the partition boundary without a per-frame
    /// division and remains a deterministic function of in-period frame
    /// position, so callback chunking cannot change the quantum order.
    #[inline]
    fn pump_spread_quanta(&mut self) {
        let total = self.spread_quanta_total;
        if total == 0 {
            return;
        }
        self.spread_schedule_error += total;
        while self.spread_schedule_error >= self.partition_size && self.spread_quanta_done < total {
            self.spread_schedule_error -= self.partition_size;
            self.run_spread_quantum();
        }
    }

    #[inline]
    fn run_spread_quantum(&mut self) {
        let channel = self.spread_channel;
        // Partitions 1..tail_partitions read history committed at least one
        // full period ago; partition 0 is only available at the boundary.
        let partition = self.spread_partition;
        let spectrum_size = self.workspace.scratch_spectrum.len();
        let history_start = self.spread_history_slot * spectrum_size;
        let ir_start = partition * spectrum_size;

        // A slot above the watermark holds no post-reset input. Skipping it is
        // equivalent to accumulating a zero spectrum, and it must not skip the
        // schedule bookkeeping below — the boundary asserts every quantum ran.
        if self.spread_history_slot < self.history_valid_slots {
            let PartitionedChannelState {
                tail_ir_ffts,
                input_history_ffts,
                tail_accum_spectrum,
                ..
            } = &mut self.channel_states[channel];
            accumulate_spectrum_in_place(
                tail_accum_spectrum,
                &input_history_ffts[history_start..history_start + spectrum_size],
                &tail_ir_ffts[ir_start..ir_start + spectrum_size],
            );
        }
        self.spread_quanta_done += 1;
        self.spread_channel += 1;
        if self.spread_channel == self.channels {
            self.spread_channel = 0;
            self.spread_partition += 1;
            self.spread_history_slot = if self.spread_history_slot == 0 {
                self.tail_partitions - 1
            } else {
                self.spread_history_slot - 1
            };
        }
    }

    #[inline]
    fn advance_partition_block(&mut self) -> Result<(), ProcessError> {
        self.block_pos += 1;
        if self.block_pos == self.partition_size {
            self.commit_input_block()?;
            self.block_pos = 0;
        }
        Ok(())
    }

    fn prepare_tail_output_block(&mut self) -> Result<(), ProcessError> {
        debug_assert_eq!(
            self.spread_quanta_done, self.spread_quanta_total,
            "spread schedule must complete before the partition boundary"
        );
        let tail_partitions = self.tail_partitions;
        let partition_size = self.partition_size;
        let inv_fft_size = self.inv_fft_size;
        let spectrum_size = self.workspace.scratch_spectrum.len();
        // The boundary commit already advanced the cursor, so the newest block
        // sits one slot behind it.
        let newest_slot = (self.history_cursor + tail_partitions - 1) % tail_partitions;

        let Self {
            channel_states,
            fft_inverse,
            workspace,
            ..
        } = self;

        // The first boundary after a reset lands before any commit, so the
        // "newest" slot is the one the cursor wrapped past and still holds
        // pre-reset input. Gate it on the same watermark as the spread quanta.
        let newest_is_valid = newest_slot < self.history_valid_slots;

        for state in channel_states.iter_mut() {
            if newest_is_valid {
                let PartitionedChannelState {
                    tail_ir_ffts,
                    input_history_ffts,
                    tail_accum_spectrum,
                    ..
                } = state;
                let history_start = newest_slot * spectrum_size;
                accumulate_spectrum_in_place(
                    tail_accum_spectrum,
                    &input_history_ffts[history_start..history_start + spectrum_size],
                    &tail_ir_ffts[..spectrum_size],
                );
            }

            // The inverse FFT consumes the accumulator; clear it afterwards so
            // the next period's spread quanta start from zero.
            fft_inverse
                .process_with_scratch(
                    &mut state.tail_accum_spectrum,
                    &mut workspace.scratch_real,
                    &mut workspace.fft_scratch,
                )
                .map_err(|_| ProcessError::Backend {
                    processor: "FFTConvolver",
                    operation: "inverse partition FFT",
                    message: "real FFT buffer invariant failed",
                })?;
            state.tail_accum_spectrum.fill(Complex::new(0.0, 0.0));

            for frame in 0..partition_size {
                state.tail_output_block[frame] =
                    workspace.scratch_real[frame] * inv_fft_size + state.tail_overlap[frame];
                state.tail_overlap[frame] =
                    workspace.scratch_real[frame + partition_size] * inv_fft_size;
            }
        }

        self.spread_quanta_done = 0;
        self.spread_schedule_error = 0;
        self.spread_channel = 0;
        self.spread_partition = 1;
        self.spread_history_slot = if self.history_cursor == 0 {
            self.tail_partitions - 1
        } else {
            self.history_cursor - 1
        };
        Ok(())
    }

    fn commit_input_block(&mut self) -> Result<(), ProcessError> {
        let history_slot = self.history_cursor;
        let partition_size = self.partition_size;
        let spectrum_size = self.workspace.scratch_spectrum.len();

        for channel in 0..self.channels {
            self.workspace.scratch_real[..partition_size]
                .copy_from_slice(&self.channel_states[channel].input_block);
            self.workspace.scratch_real[partition_size..].fill(0.0);

            self.fft_forward
                .process_with_scratch(
                    &mut self.workspace.scratch_real,
                    &mut self.workspace.scratch_spectrum,
                    &mut self.workspace.fft_scratch,
                )
                .map_err(|_| ProcessError::Backend {
                    processor: "FFTConvolver",
                    operation: "forward partition FFT",
                    message: "real FFT buffer invariant failed",
                })?;

            let state = &mut self.channel_states[channel];
            let spectrum_start = history_slot * spectrum_size;
            state.input_history_ffts[spectrum_start..spectrum_start + spectrum_size]
                .copy_from_slice(&self.workspace.scratch_spectrum);
            state.input_block.fill(0.0);
        }

        // Slot `history_slot` now holds post-reset input. Because commits run in
        // cursor order from 0, advancing the watermark by one keeps the
        // "valid iff index < watermark" invariant without tracking each slot.
        if self.history_valid_slots < self.tail_partitions {
            self.history_valid_slots += 1;
        }

        self.history_cursor += 1;
        if self.history_cursor == self.tail_partitions {
            self.history_cursor = 0;
        }
        Ok(())
    }
}

#[inline]
fn transition_weight(frame: usize, total_frames: usize, start_wet: f64, target_wet: f64) -> f64 {
    if total_frames <= 1 {
        return target_wet;
    }
    let t = (frame.min(total_frames - 1) as f64) / (total_frames - 1) as f64;
    let smooth = t * t * (3.0 - 2.0 * t);
    start_wet + (target_wet - start_wet) * smooth
}

#[inline]
fn multiply_spectrum_in_place(
    samples: &mut [Complex<f64>],
    ir_fft: &[Complex<f64>],
    ir_fft_stride: usize,
) {
    debug_assert_eq!(samples.len(), ir_fft.len().div_ceil(ir_fft_stride));

    #[cfg(target_arch = "x86_64")]
    if std::is_x86_feature_detected!("avx2") && std::is_x86_feature_detected!("fma") {
        if ir_fft_stride == 1 {
            // SAFETY: AVX2+FMA checked above; `samples.len() == ir_fft.len()`.
            unsafe {
                multiply_spectrum_stride1_avx2_fma(samples, ir_fft);
            }
            return;
        }
        if ir_fft_stride == 2 {
            // SAFETY: AVX2+FMA checked above; `samples.len() == ir_fft.len().div_ceil(2)`.
            unsafe {
                multiply_spectrum_stride2_avx2_fma(samples, ir_fft);
            }
            return;
        }
    }

    for (sample, ir) in samples.iter_mut().zip(ir_fft.iter().step_by(ir_fft_stride)) {
        let re = sample.re * ir.re - sample.im * ir.im;
        let im = sample.re * ir.im + sample.im * ir.re;
        sample.re = re;
        sample.im = im;
    }
}

#[inline]
pub(super) fn accumulate_spectrum_in_place(
    accumulator: &mut [Complex<f64>],
    input_fft: &[Complex<f64>],
    ir_fft: &[Complex<f64>],
) {
    debug_assert_eq!(accumulator.len(), input_fft.len());
    debug_assert_eq!(accumulator.len(), ir_fft.len());

    #[cfg(target_arch = "x86_64")]
    if std::is_x86_feature_detected!("avx2") && std::is_x86_feature_detected!("fma") {
        // SAFETY: AVX2+FMA checked above; all three slices have identical length.
        unsafe {
            accumulate_spectrum_avx2_fma(accumulator, input_fft, ir_fft);
        }
        return;
    }

    for ((acc, input), ir) in accumulator.iter_mut().zip(input_fft).zip(ir_fft) {
        let re = input.re * ir.re - input.im * ir.im;
        let im = input.re * ir.im + input.im * ir.re;
        acc.re += re;
        acc.im += im;
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
unsafe fn multiply_spectrum_stride1_avx2_fma(
    samples: &mut [Complex<f64>],
    ir_fft: &[Complex<f64>],
) {
    use std::arch::x86_64::{
        _mm256_fmaddsub_pd, _mm256_loadu_pd, _mm256_movedup_pd, _mm256_mul_pd, _mm256_permute_pd,
        _mm256_storeu_pd,
    };

    let len = samples.len();
    let pairs = len / 2;
    let s_ptr = samples.as_mut_ptr() as *mut f64;
    let ir_ptr = ir_fft.as_ptr() as *const f64;

    for pair in 0..pairs {
        let offset = pair * 4;
        let a = _mm256_loadu_pd(s_ptr.add(offset));
        let b = _mm256_loadu_pd(ir_ptr.add(offset));
        let b_re = _mm256_movedup_pd(b);
        let b_im = _mm256_permute_pd(b, 0b1111);
        let a_swap = _mm256_permute_pd(a, 0b0101);
        let prod = _mm256_fmaddsub_pd(a, b_re, _mm256_mul_pd(a_swap, b_im));
        _mm256_storeu_pd(s_ptr.add(offset), prod);
    }

    if !len.is_multiple_of(2) {
        let tail = len - 1;
        let sample = &mut samples[tail];
        let ir = ir_fft[tail];
        let re = sample.re * ir.re - sample.im * ir.im;
        let im = sample.re * ir.im + sample.im * ir.re;
        sample.re = re;
        sample.im = im;
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
unsafe fn multiply_spectrum_stride2_avx2_fma(
    samples: &mut [Complex<f64>],
    ir_fft: &[Complex<f64>],
) {
    use std::arch::x86_64::{
        _mm256_fmaddsub_pd, _mm256_loadu_pd, _mm256_movedup_pd, _mm256_mul_pd,
        _mm256_permute2f128_pd, _mm256_permute_pd, _mm256_storeu_pd,
    };

    let len = samples.len();
    let pairs = len / 2;
    let s_ptr = samples.as_mut_ptr() as *mut f64;
    let ir_ptr = ir_fft.as_ptr() as *const f64;

    for pair in 0..pairs {
        let s_off = pair * 4;
        let ir_off = pair * 8;
        let a = _mm256_loadu_pd(s_ptr.add(s_off));
        let ir0 = _mm256_loadu_pd(ir_ptr.add(ir_off));
        let ir1 = _mm256_loadu_pd(ir_ptr.add(ir_off + 4));
        let b = _mm256_permute2f128_pd(ir0, ir1, 0x20);
        let b_re = _mm256_movedup_pd(b);
        let b_im = _mm256_permute_pd(b, 0b1111);
        let a_swap = _mm256_permute_pd(a, 0b0101);
        let prod = _mm256_fmaddsub_pd(a, b_re, _mm256_mul_pd(a_swap, b_im));
        _mm256_storeu_pd(s_ptr.add(s_off), prod);
    }

    if !len.is_multiple_of(2) {
        let tail = len - 1;
        let sample = &mut samples[tail];
        let ir = ir_fft[tail * 2];
        let re = sample.re * ir.re - sample.im * ir.im;
        let im = sample.re * ir.im + sample.im * ir.re;
        sample.re = re;
        sample.im = im;
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
unsafe fn accumulate_spectrum_avx2_fma(
    accumulator: &mut [Complex<f64>],
    input_fft: &[Complex<f64>],
    ir_fft: &[Complex<f64>],
) {
    use std::arch::x86_64::{
        _mm256_add_pd, _mm256_fmaddsub_pd, _mm256_loadu_pd, _mm256_movedup_pd, _mm256_mul_pd,
        _mm256_permute_pd, _mm256_storeu_pd,
    };

    let len = accumulator.len();
    let pairs = len / 2;
    let acc_ptr = accumulator.as_mut_ptr() as *mut f64;
    let in_ptr = input_fft.as_ptr() as *const f64;
    let ir_ptr = ir_fft.as_ptr() as *const f64;

    for pair in 0..pairs {
        let offset = pair * 4;
        let a = _mm256_loadu_pd(in_ptr.add(offset));
        let b = _mm256_loadu_pd(ir_ptr.add(offset));
        let cur = _mm256_loadu_pd(acc_ptr.add(offset));
        let b_re = _mm256_movedup_pd(b);
        let b_im = _mm256_permute_pd(b, 0b1111);
        let a_swap = _mm256_permute_pd(a, 0b0101);
        let prod = _mm256_fmaddsub_pd(a, b_re, _mm256_mul_pd(a_swap, b_im));
        _mm256_storeu_pd(acc_ptr.add(offset), _mm256_add_pd(cur, prod));
    }

    if !len.is_multiple_of(2) {
        let tail = len - 1;
        let acc = &mut accumulator[tail];
        let input = input_fft[tail];
        let ir = ir_fft[tail];
        let re = input.re * ir.re - input.im * ir.im;
        let im = input.re * ir.im + input.im * ir.re;
        acc.re += re;
        acc.im += im;
    }
}

#[cfg(test)]
mod tests;
