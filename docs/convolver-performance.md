# Convolver performance

This page describes supported FFT convolution routes and measured trade-offs.
Timings are local Windows observations using synthetic impulses and callback
buffers.

## Supported routing

The convolver uses direct FIR processing for impulse responses up to eight
taps, overlap-save for ordinary responses, adaptive FFT sizes for selected
medium responses, uniform partitioning for long responses and a scheduled late
tier for long stereo responses.

For stereo impulse responses of at least 65,536 taps per channel, the first
8,192 taps use the base partitioned engine and later taps use a scheduled
4,096-frame tier. The late tier preserves the full impulse response, adds no
external algorithmic latency and retains the existing finite tail. Other
channel counts do not use the late tier and follow the normal route selection.

Processing state and FFT workspaces are allocated during construction.
Processing, reset and finish do not allocate. AVX2/FMA spectral kernels are
selected at construction when available, with scalar fallbacks for other CPUs.

## Measured results

A pinned paired run on a 12th Gen Intel Core i5-12500H with Windows MSVC and
rustc 1.93.1 measured 65,536-tap stereo convolution as follows:

| Callback frames | Before ns/sample | After ns/sample | CPU change |
| --- | ---: | ---: | ---: |
| 64 | 164.533 | 135.357 | −17.7% |
| 512 | 84.936 | 53.068 | −37.5% |

The late tier retains approximately 766 KiB more Rust heap per instance. At
64-frame callbacks, the measured p99 increased by 2.3 μs, from 29.7 to
32.0 μs. The maximum observed 64-frame callback was 82.7 μs in the optimized
run. These distributions describe the recorded workload.

A separate focused run for shared FFT workspaces and AVX2/FMA frequency-domain
products reported 25.2–44.2% lower throughput cost at 8,192–65,536 taps and
8.8–14.7% at selected 2,047/4,096-tap cases. Shared adaptive scratch reduced
retained memory by 65,552 bytes for the tested configurations. This run used a
different baseline and is not combined with the long-IR results above.

The short-FIR path now extends direct processing through eight taps. A paired
heavy probe measured gains of approximately 40–46% for five- and eight-tap
cases at 64-frame callbacks. Nine taps remains on overlap-save. A 16-tap direct
candidate was slower in the measured stereo workload and was not adopted.

## Limits and channel routing

The six-channel, 65,536-tap, 64-frame late-tier candidate reached a measured
maximum callback time of 2,148.6 μs against a 1,333.3 μs callback period at
48 kHz. The late tier is therefore restricted to stereo. This is a local
maximum from a finite run and does not characterize all scheduling conditions.

The late tier trades additional memory for lower steady CPU cost on its
supported stereo workload. The 64-frame p99 increase remains visible. These
results do not measure a real device callback, multi-instance contention or
end-to-end playback latency.

## Validation

Convolver tests compare direct and FFT output across tap boundaries, chunking,
reset, dry/wet transitions and complete tails. Processing and reset have
allocation checks. Performance probes measure throughput and per-callback
timing separately.

Run the standard and pinned convolver matrices with:

```text
cargo +1.99.1 bench --bench audio_convolver_perf -- --heavy --enforce --out target/bench-reports/convolver.json
cargo +1.99.1 bench --bench audio_convolver_perf -- --heavy --enforce --pinned --pin-core 2 --out target/bench-reports/convolver-pinned.json
```

For short-FIR crossover changes, also run `audio_fir_eq_perf` and the
convolver test suite. Raw trial dumps remain in the ignored local benchmark
directory.
