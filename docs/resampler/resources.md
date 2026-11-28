# Resampler resources

CoreSinc is the project-owned pure-Rust backend selected by the default
`rubato` feature. Construction, steady processing and process memory have
separate costs.

## Construction

Minimum- and maximum-phase kernels are derived from the reduced rate ratio and
quality. The process-wide LRU cache stores reusable minimum-phase kernels and
retains at most 16 entries and 4 MiB of coefficient data. It is consulted only
during construction. CPU feature detection for contiguous AVX2/FMA kernels
also occurs during construction.

For High/Minimum 44.1→48 kHz stereo, the earlier repeated-construction median
was 32.46 ms. Later cache-hit runs measured 0.43–0.55 ms. Cold first
construction remained approximately 29–39 ms.

Run the constructor benchmark on Windows with a pinned core:

```text
cargo +1.99.1 bench --bench audio_resampler_init_perf -- --heavy --pinned --pin-core 2 --out target/bench-reports/resampler-init.json
```

Cold trials run in child processes, and subsequent construction is measured
separately. The JSON report includes compiler, target, feature and scheduling
metadata.

## Retained memory

A Windows resource run measured the following owned Rust allocation totals per
instance before the minimum-phase cache was introduced. The figures exclude
the later process-wide cache and caller-provided input/output buffers.

| Configuration | Retained Rust heap |
| --- | ---: |
| Stereo 44.1→48 kHz | 88.16 KiB |
| Stereo 48→44.1 kHz | 88.17 KiB |
| Stereo 44.1→96 kHz | 143.03 KiB |
| Stereo 96→44.1 kHz | 72.01 KiB |
| Six-channel 44.1→48 kHz | 146.53 KiB |

The global kernel cache has its own 4 MiB upper bound. Process RSS, allocator
reservation, native library allocation and caller-provided buffers are separate
memory scopes.

## External engine memory

Resource probes report Rust adapter allocations, Windows process commit,
working set and process-heap busy blocks separately. Process-heap increments
include adapter/runtime allocations and allocator slabs. They are page-granular
and may omit mapped or direct VirtualAlloc storage. They overlap Rust heap
measurements and must not be added to them.

Caller output capacity can affect native workspace allocation. A process-memory
comparison therefore describes the tested capacity policy and does not rank
each engine's minimum memory requirement.

## Reproduction

Run the resource benchmark with explicit library paths for optional native
engines:

```text
cargo +1.99.1 bench --bench audio_resampler_comparison_perf --features raw-rubato -- --resources --pinned --pin-core 2 --out target/bench-reports/resampler-resources.json
```

Add `--resource-memory-only` for construction and lifecycle snapshots without
steady timing. Use the same engine set, output capacity, compiler and
scheduling when comparing runs. Reports remain under the ignored `target/`
directory.
