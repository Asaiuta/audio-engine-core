# Documentation

Reference material for audio-engine-core. Performance figures describe the
measured host and workload.

## API and integration

- [Streaming API](api-streaming.md) covers public entry points, composition,
  ownership, feature gates and application boundaries.
- [Quality and performance](quality.md) summarizes signal contracts, realtime
  behavior, benchmark scope and reproduced results.

## Resampler

CoreSinc is the project-owned Rust backend. Its stable runtime identifier is `rust`.

- [Resampler comparison](resampler/comparison.md) summarizes supported routes,
  selected cross-engine results, quality scope and focused optimizations.
- [Resampler resources](resampler/resources.md) describes construction cost,
  retained memory and process-memory scope.
- [Resampler replacement contract](resampler/replacement.md) defines behavioral and quality acceptance requirements.

## Convolution

- [Convolver performance](convolver-performance.md) describes supported
  routing, measured CPU/memory trade-offs and callback limits.

## Setup

- [Installation](installation.md) documents the optional native SoXR backend.
