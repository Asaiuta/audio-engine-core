# Quality and performance

This page summarizes audio-quality contracts and selected performance results
for audio-engine-core. Figures describe their tested host, compiler, route and
workload. They do not represent device latency or guarantees on other systems.

## Evidence policy

A result is a release gate only when its benchmark or test defines a pass
condition and a complete-coverage rule. Report-only timings remain diagnostic
unless compared with a compatible same-machine baseline.

| Evidence | Use |
| --- | --- |
| Unit and integration tests | Deterministic signal, lifecycle, chunking and boundary contracts |
| Quality benchmarks | Finite synthetic signal measurements with explicit thresholds |
| Performance benchmarks | Same-machine timing and regression comparison |
| Local JSON reports | Raw trials and environment metadata under the ignored `target/` directory |

New benchmark runs write raw trial dumps to the ignored local `target/`
directory. This page reports selected results without reproducing trial-level
records.

## Audio quality

The quality probes render native f64 buffers. They do not include an audio
device, operating-system mixer, DAC, ADC, microphone or listening panel.

| Area | Current evidence |
| --- | --- |
| Loudness | Integrated loudness matches direct ebur128 evaluation to 0.000000 LU. Optional EBU Tech 3341/3342 reference vectors are skipped when unavailable. |
| True peak | The intersample-stress limiter probe reaches −1.00 dBTP from a +0.10 dBTP input. The full output-render chain enforces a −1.00 dBTP ceiling. |
| IIR equalizer | Maximum target-response error is 0.0000 dB at the 62 Hz, 1 kHz and 8 kHz reference points. |
| Saturation | The selected 4× Tube stress probe reduces fitted alias energy by 16.3 dB relative to direct processing. |
| Crossfeed | The selected Bauer probe measures −17.73 dB at 80 Hz and −27.27 dB at 2 kHz. Mix updates preserve filter history. |
| Convolution | Direct and FFT implementations are checked against independent numerical references, including chunking, reset, in-place processing and complete finite tails. |
| Analysis | Spectrum, descriptors, mel/MFCC, HPSS and pitch use analytic or direct numerical oracles. These measurements make no musical-accuracy claim. |

The resampler quality grid measures selected passband, alias, image, distortion,
phase, transient, channel-isolation, DC, step and stream-lifecycle cases. A
finite grid describes only its tested points.

## Realtime and lifecycle contracts

Prepared callback processing uses preallocated state. Tests cover
allocation-free steady-state processing for processors that expose this
contract, along with reset, finish, drain, exact frame progress and channel
isolation.

The callback path must not allocate, lock, log, perform I/O or execute
unbounded work. Processor construction, filter design, resampler kernel
creation and other setup work belong on a control or worker thread.

The time-stretch adapter is worker-side processing. Its exact-demand cycles can
exceed an audio callback period, so it does not implement the callback
processor trait.

## Performance snapshot

The recent Resampler measurements used Windows x86_64, rustc 1.99.1 and
affinity to logical core 2. The benchmark did not report a CPU model. The
results below are local paired observations for High/Minimum 44.1→48 kHz.

| Channels | Earlier median | Optimized median | Change |
| --- | ---: | ---: | ---: |
| Mono | 49.350 ns/input sample | 35.219 ns/input sample | −28.6% |
| Stereo | 24.356 ns/input sample | 23.739 ns/input sample | −2.5% |
| Six | 35.311 ns/input sample | 21.242 ns/input sample | −39.8% |

The AVX2/FMA dot kernel is selected during construction when the CPU supports
both features. Scalar processing remains available on other CPUs. These
measurements cover the contiguous-polyphase path.

The bounded minimum-phase kernel cache changes repeated construction cost
within one process. For High/Minimum 44.1→48 kHz stereo, cache-hit medians were
0.43–0.55 ms compared with 32.46 ms in an earlier repeated-construction run.
Cold first construction remained approximately 29–39 ms. The cache reduces
repeated setup work, not cold filter-design cost.

Other component measurements come from separate local runs:

- **4× Tube saturation.** Folding the near-symmetric 33-tap decimator reduced
  isolated median cost by 32.9%, 33.2%, 24.6% and 16.8% at 64, 128, 256 and
  512 frames. The enforced quality run passed all 50 gates. Measured alias
  reduction remained 16.3236 dB and wanted-fundamental change remained
  +0.3512 dB, unchanged within measurement precision.
- **TruePeakDetector and LoudnessMeter.** Across repeated 11-trial component
  runs on an Intel Core i5-12500H, contiguous phase processing measured
  21.526 ns/sample at baseline and 4.736–5.173 ns/sample with SIMD. The
  two-channel strided case measured 20.847 and 4.765–5.559 ns/channel-sample.
  The 4,096-frame LoudnessMeter case measured 28.373 and 11.994–12.221
  ns/input-sample. Maximum finite-input phase and linear-peak error stayed
  within 2e-14; accumulated dBTP change stayed within 1e-9 dB. The quality
  report passed all 50 gates, including nine available EBU reference points.
- **IIR equalizer and DynamicLoudness.** An 84-case, nine-trial processor
  matrix measured 35.44% lower median cost for sparse settled EQ, 54.84% for
  flat EQ and 73.73% for pre-gain-only DynamicLoudness. Active filtering and
  changing-control cases remained near parity. The retained paths match the
  scalar recurrence bit-for-bit, and the callback-chain comparisons stayed
  within their median and p95 regression limits.
- **Spectrum and callback chain.** A paired SpectrumAnalyzer run measured
  29.14 to 23.89 ns/input sample. A separate 512-frame callback-chain run
  measured 95.77 to 74.75 ns/sample without convolution and 115.19 to
  87.10 ns/sample with convolution.
- **Long-IR convolution.** The supported stereo late-tier route and its CPU,
  memory and callback-tail limits are described in
  [Convolver performance](convolver-performance.md).

These measurements are independent and must not be combined into a cumulative
speedup. Selected cross-engine resampler results and their quality scope are in
the [Resampler comparison](resampler/comparison.md).

## Reproduce and validate

Run the owned Resampler tests under both supported feature configurations:

```text
cargo +1.99.1 test --lib processor::resampler
cargo +1.99.1 test --no-default-features --features rubato --lib processor::resampler
cargo +1.99.1 fmt --all -- --check
cargo +1.99.1 clippy --all-targets -- -D warnings
```

Run the focused processing, component and construction probes:

```text
cargo +1.99.1 bench --bench audio_resampler_matrix_perf -- --focused-nonlinear-dot --pinned --pin-core 2 --out target/bench-reports/resampler-dot.json
cargo +1.99.1 bench --bench audio_resampler_init_perf -- --heavy --pinned --pin-core 2 --out target/bench-reports/resampler-init.json
cargo +1.99.1 bench --bench audio_component_perf -- --heavy --enforce --pinned --pin-core 2 --out target/bench-reports/components.json
cargo +1.99.1 bench --bench audio_callback_chain_perf -- --heavy --enforce --out target/bench-reports/callback-chain.json
```

For release validation, also run `cargo test --all-features`,
`cargo test --no-default-features --features rubato`, public API snapshots,
SemVer checks, documentation builds and package verification. See the release
checklist in [CONTRIBUTING.md](../CONTRIBUTING.md).

Performance baselines are comparable only when compiler, target, feature set,
workload geometry, benchmark mode and scheduling conditions match. The default
performance gate allows up to a 10% median regression. Callback-tail gates use
their own p99 and p99.9 limits.

## Scope

This project measures rendered-buffer quality and processor execution. It does
not measure DAC or driver latency, device scheduling, end-to-end application
response, network streaming, subjective listening quality or cross-machine
absolute performance. Those require an application and device-level test.
