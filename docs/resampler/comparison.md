# Resampler comparison

CoreSinc is the project-owned pure-Rust backend. Its stable runtime identifier
is `rust`. The default `rubato` Cargo feature selects CoreSinc, while
production code has no runtime Rubato dependency. The opt-in `soxr` feature
selects the native SoX VHQ backend. The `raw-rubato` feature is for benchmark
controls.

## Processing routes

CoreSinc selects a route from the phase and reduced rate ratio:

- Exact 2× High/Linear conversion uses a symmetric half-band FIR.
- Common ratios use the owned FFT stream.
- Large reduced ratios use output-driven windowed sinc with bounded history.
- Nonlinear Minimum/Maximum phase with small interpolation factors uses
  spectral overlap-save and an exact decimation fold.
- Other nonlinear ratios use contiguous polyphase convolution with
  construction-time SIMD dispatch.

The selected route preserves exact consumed and produced frame counts, reset
behavior, finite tail and latency metadata. Construction performs filter design
and may use the bounded minimum-phase kernel cache. Processing does not access
that cache.

## Throughput

The table summarizes a selected stereo comparison workload at 44.1→48 kHz.
Measurements use 512-frame input blocks and report median nanoseconds per input
scalar sample.

| Engine and recipe | Median ns/input sample |
| --- | ---: |
| CoreSinc, owned Rust | 6.615 |
| Project SoXR, High/Linear | 6.892 |
| FFmpeg SWR, selected default | 4.640 |

These Windows x86_64 results compare different engine recipes. FFmpeg's
selected short SIMD filter measured faster, while CoreSinc's longer filter
retained much stronger measured near-stopband rejection in the tested quality
grid. The timings and finite tone points do not establish equal quality or a
universal ranking.

A focused High/Minimum 44.1→48 kHz contiguous-polyphase run measured the
following paired changes:

| Channels | Earlier median | Optimized median | Change |
| --- | ---: | ---: | ---: |
| Mono | 49.350 ns/input sample | 35.219 ns/input sample | −28.6% |
| Stereo | 24.356 ns/input sample | 23.739 ns/input sample | −2.5% |
| Six | 35.311 ns/input sample | 21.242 ns/input sample | −39.8% |

The run was pinned to logical core 2 under rustc 1.99.1. The CPU model was not
available in the report. Stereo was effectively unchanged in this measurement.

For repeated High/Minimum 44.1→48 kHz stereo construction, cache hits measured
0.43–0.55 ms, compared with 32.46 ms in the earlier repeated-construction run.
Cold first construction remained about 29–39 ms. The cache is bounded to 16
entries and 4 MiB of kernel data. Construction measurements are control-thread
costs.

## Quality and lifecycle

Quality and lifecycle checks cover:

- Passband response, transition and stopband samples, alias and image rejection,
  distortion, phase and transient behavior.
- Independent channel excitation, DC and both step polarities.
- Exact duration, irregular input chunks, reset-to-fresh equivalence and
  complete drain.
- Allocation-free steady processing and bounded initialization geometry.
- Scalar-oracle agreement for contiguous dot kernels and numerical equivalence
  of spectral and time-domain polyphase paths within tested tolerances.

The tested spectrum is finite and does not prove a continuous-band bound.
Benchmark results do not include audio-device scheduling or end-to-end
playback latency.

## Reproduction

Run the focused SIMD comparison and constructor probe with matching compiler,
features and scheduling:

```text
cargo +1.99.1 bench --bench audio_resampler_matrix_perf -- --focused-nonlinear-dot --pinned --pin-core 2 --out target/bench-reports/resampler-dot.json
cargo +1.99.1 bench --bench audio_resampler_init_perf -- --heavy --pinned --pin-core 2 --out target/bench-reports/resampler-init.json
```

The cross-engine benchmark requires explicit native library paths for optional
engines. Reports are written under the ignored `target/` directory. Raw reports
are not distributed with the source tree.

Run the owned streaming tests under both supported feature configurations:

```text
cargo +1.99.1 test --lib processor::resampler
cargo +1.99.1 test --no-default-features --features rubato --lib processor::resampler
```

See [resource notes](resources.md) for per-instance memory and construction
scope, and the [replacement contract](replacement.md) for acceptance
requirements.
