> Workspace migration: AutoMix now belongs to `audio-automix`. Current commands
> and validation live in [its accuracy guide](../crates/audio-automix/docs/automix-accuracy.md).
> Core component schema 2 omits AutoMix; its dated timing tables below are historical
> evidence from the combined crate. The new package's cost protocol has a separate baseline.

# Audio Quality & Performance Evidence

> `audio-engine-core` treats audio quality and realtime behavior as measurable
> engineering properties.

This document is the detailed evidence layer behind the quality claims
summarized in the project README. It defines the evidence model used to
validate the crate's:

- **Audio quality** — numerical correctness and signal-quality behavior.
- **Realtime safety** — callback execution, deadline behavior, and allocation
  constraints.
- **Performance** — processing cost and regression stability.
- **Lifecycle correctness** — streaming, reset, drain, gapless, and ownership
  transitions.
- **Reproducibility** — deterministic fixtures, public-API benchmarks, and
  compatible baseline comparison.

The benchmark suite is intentionally divided into **quality gates**,
**realtime-safety gates**, **performance evidence**, and **report-only
measurements**.

Results on this page are representative measurements from specific machines,
builds, and configurations. They are evidence of the measured workload, not
universal hardware guarantees.

## Evidence Model

Every measurement belongs to one of four evidence classes.

| Class | Purpose | CI-enforced |
| --- | --- | --- |
| Quality gate | Deterministic correctness / signal-quality invariant | Yes |
| Realtime-safety gate | Callback correctness and deadline integrity | Yes |
| Performance regression | Same-machine regression detection | With baseline |
| Report-only | Exploratory or environment-sensitive measurement | No |

**Gate vs evidence.** A measurement becomes a gate only when it carries a
pass/fail contract:

```text
                 Measurement
                      │
          ┌───────────┴───────────┐
          │                       │
       Evidence                  Gate
          │                       │
   useful information       pass/fail contract
```

A THD+N figure is evidence; `full_output_chain_worst_true_peak ≤ -1 dBTP` is a
gate. A 1052× realtime decoder figure is evidence; it declares no contract.
This distinction runs through every section below.

**Enforcement semantics.** Quality `--enforce` applies deterministic objective
gates while keeping report-only metrics and missing optional corpora distinct.
Performance `--enforce` validates finite timing, stable case keys, and report
integrity for the work each probe actually recorded; it does not by itself
prove that every intended case ran. Probes state their own completeness rule:
the fixture-driven `audio_gapless_comparison_perf` fails on any attempted
fixture whose correctness probe could not produce a verdict (reported as
`probe_failures`), but a fixture that was never supplied is recorded as
`skipped` and gates nothing. Timing remains report-only unless a compatible
same-machine baseline is supplied; the default gate allows exactly 10% median
regression and fails above it.

---

## Evidence Summary

The representative results below are the numbers cited by the README; the
sections that follow provide methodology, gates, and reproduction for each.

| Domain | Representative result | Evidence type |
| --- | ---: | --- |
| EBU R128 integrated parity vs direct `ebur128` | **0.000000 LU** | deterministic gate |
| Resampler THD+N, 44.1 → 48 kHz (SoXR) | **−187.0 dB** | quality measurement |
| Resampler THD+N, 44.1 → 48 kHz (Rubato UltraHigh) | **−204.9 dB** | quality measurement |
| Worst fitted alias attenuation, 96 → 48 kHz | **−290.2 dB** | quality measurement |
| True-peak limiter ceiling on intersample stress | **−1.00 dBTP** | enforced gate |
| Full output-chain worst true peak | **−1.000 dBTP** | enforced gate |
| DSP chain, 512 frames @ 48 kHz (no convolver) | **51.5 μs** (p95 callback utilization 0.51%) | performance measurement |
| DSP chain with convolver, 512 frames @ 48 kHz | **61.9 μs** (p95 callback utilization 0.60%) | performance measurement |
| Steady borrowed decode, warm local PCM/WAV | **19.79 ns/frame** (1052.5× realtime) | performance measurement |
| Generation-based parameter snapshot | **~7 ns** | exploratory performance |

---

## Analysis L1 evidence

The linear descriptor, mel/MFCC and HPSS APIs are deterministic analysis-worker
measurements. Their acceptance evidence is analytic: direct DFT/filterbank/DCT
oracles, explicit silence and non-finite handling, irregular chunk equivalence,
and steady-state `assert_no_alloc` checks. They do not imply labelled musical
accuracy or production promotion. HPSS publishes
soft spectral masks with fixed look-ahead rather than separated audio.

### AutoMix opt-in descriptor integration

`audio_automix::analyze_automix_with_descriptors` reuses bounded decoding and
adds a separate schema 1 / `native-mono-l1-v1` diagnostic report. The existing
`analysis.version = 4`, its fields and musical decisions remain unchanged.
Original entry points construct no descriptor analyzer. The fixed profile is
native-rate f64 arithmetic-mean mono, periodic Hann, FFT/hop 4096/1024,
flatness power floor `1e-20` and inclusive clipping threshold `1.0`.

The companion reports actual absolute head/tail frame intervals, signal peak/
RMS/crest/DC/clipping and ordered equal-weight centroid/flatness means. All
complete spectral publications count, including silent or polluted windows;
each metric exposes its valid denominator. Undefined values are null. Signal
includes the incomplete FFT tail, with no padding or state carried across
segments. The added loop polls cancellation at most 4096 source frames and
one descriptor FFT apart; this is not a measured latency or callback guarantee.
See the [wire and migration contract](../crates/audio-automix/docs/migration.md#opt-in-descriptor-companion).

The 2026-10-07 integration run passed per-window core oracles, independent
signal statistics, publication/nonfinite boundaries, irregular chunks and
seek/EOF/cancellation tests. Default/Rubato-only/all-features workspace runs
passed 914/880/862 tests, with two pre-existing ignored tests each. Six API
snapshots, six actual minor-policy SemVer comparisons against preserved
baselines, strict Clippy/docs, Rust 1.87, isolated package checks and both package
verifications passed. The synthetic quick suite passed 135 gates, with four
optional skips and no input errors.

All 2,595 selected recordings (MTG fit 561, MTG validation 588, GTZAN 100,
GiantSteps 661, Ballroom 685; 26 predeclared exclusions) were hash-verified and
analyzed in Head/native-rate/60-second mode. Pre-change, candidate off and
candidate on produced identical complete legacy fields, nulls, arrays and f64
bits: 2,595 equal, zero differing/error rows. All three complete output files
also had identical SHA-256. This label-free parity run proves preservation in
that population and condition; it does not establish musical improvement.

Release costs used Rust 1.93.1, Windows 11 and an Intel Core i5-12500H, with
identical dependencies/default features including core SQLite. Ten fixed PCM16
tone/pulse conditions covered 48 kHz stereo Head/Full at 5/60/300-second caps
and 44.1/96 kHz mono Head60/stereo Full60. Each identity had two warmups and
21 measured trials. CPU/wall and allocation memory used separate binaries;
memory used a fresh process for each call. All 690 timing, 690 memory and 138
cancellation records passed, and an independent collector recomputed every
saved statistic from the retained raw records.

| Measured property | Result |
| --- | --- |
| Off versus pre-change median wall time | -5.17% to +2.93%; all ten conditions within the 10% regression guideline |
| On versus off median wall time | 2.25–2.96 times; opt-in worker cost |
| 48 kHz stereo Head60 CPU / wall medians, off → on | 0.21875 / 0.22948 s → 0.53125 / 0.55191 s |
| 48 kHz stereo Full300 wall median, off → on | 2.37606 s → 5.50697 s, covering 600 seconds of PCM |
| Extra retained-result Rust allocation | 448 bytes in all ten conditions; zero additional residual after result drop |
| Difference in total Rust peak allocation, on minus off | 448–213,688 bytes across the ten conditions |
| Delayed cancellation, on, 21 measured trials | 0.2373 ms median / 0.3094 ms p95 / 0.4963 ms max from token-set start to return |

Peak differences depend on allocation lifetimes: long-window legacy tempo work
can dominate the total peak after descriptor state is dropped. They are not
the descriptor state's size. Fixed FFT/scratch geometry and bounded segment
storage provide the memory bound; requested Rust allocation sizes exclude
native heaps and allocator overhead. Separate OS working-set peaks include
process startup. All three identities retained the same 8,928-byte process
residual after result drop; no additional descriptor residual was observed.

CPU uses Windows process kernel+user time, observed in 15.625 ms increments,
so short-case percentages have coarse resolution. The median guideline is
not a tail-latency guarantee: 96 kHz stereo Full60 off p95 wall time rose from
0.96885 to 1.09959 s. Trials are synthetic local files, not a music/codec/network
population or a realtime guarantee; small off speedups are not claimed as an
optimization. Cancellation used a fixed 10 ms delayed request with confirmed
token-set completion before return; pre-open and delayed cases stayed separate.
All 126 measured cancellations returned the outer typed cancellation; forced
driver tests separately cover the preserved nested decoder cancellation path.
Historical descriptor/AutoMix timing tables below do not measure this integration.

AudioPlayer request/cache/runtime validation and diagnostic display remain a
separate pending integration. This report establishes no automatic transition
benefit, multichannel peak guarantee or real-music detector improvement.

### L1 descriptor evidence (2026-09-23)

`analysis::DescriptorAnalyzer` provides deterministic measurements of supplied
mono PCM. It is independent of the display analyzer: no log rebanding, tilt,
dB clamp, 0..1 normalization, temporal smoothing or peak hold. It reuses the
original window definition and owns a separate real FFT. These descriptors
make no claim about musical key, timbre class, structure, tempo accuracy or
AutoMix readiness, and do not change the AutoMix schema.

The first spectral frame ends after N input samples and subsequent frames
after each configured hop. Incomplete tails are not padded. Subtract the
unwindowed frame mean before windowing; use power `|FFT/N|^2` on bins
1 through N/2 inclusive (DC excluded, Nyquist included, no bin doubling).
Centroid and bandwidth are power-weighted mean and standard deviation in Hz.
Rolloff is the smallest cumulative-power quantile bin, so a uniform brickwall
band has 85% rolloff near 85% of its extent, not at the cutoff.

Flatness is geometric/arithmetic mean of floored power; the configurable
absolute power floor defaults to `1e-20` and affects both means. A rectangular
window single-periodogram white-noise estimator converges near 0.561, not 1.
An equal-power spectrum gives 1. Contrast is `10*log10(top_mean/bottom_mean)`
over the largest/smallest `ceil(0.2 * bins)` powers in each documented band.
There is no contrast floor: insufficient bins or a zero valley are undefined.

Signal output covers all samples since reset, including the spectral tail:
sample peak, RMS, linear peak/RMS crest, mean DC, absolute-threshold clipping
count/fraction (inclusive, default threshold 1), and strict opposite-sign
adjacent pairs divided by N-1. Exact zeros cross neither neighbour. Multiply
ZCR by sample rate for crossings/second. Silent spectral descriptors and
silent crest are absent; zero RMS/peak/DC/clipping/ZCR are defined. Before
any input all signal measurements are absent; ZCR needs at least two samples.
Non-finite input invalidates containing spectral windows and cumulative signal
measurements; spectral frames recover after it leaves the ring, cumulative
measurements require reset. Finite extreme samples are scaled before squaring.

Evidence: `src/analysis/descriptors/tests.rs` uses tone, synthetic brickwall,
brown/pink/white tilt, equal-power impulse, seeded white noise, explicit
contrast powers, sine/square/impulse/DC forms, direct DFT, and frozen original
window formulas. Tolerances are one FFT bin for tone centroid/rolloff,
`0.025` around `0.56146` for the mean of 32 white-noise frames, and floating-
point tolerances stated in each closed-form test. Chunk sizes 1/7/64/1000
are compared by bits; first/primed pushes, accessors and reset are guarded by
`assert_no_alloc`. The error matrix is rejected before allocation. No corpus
was downloaded or scored. Allocation freedom is not a callback latency claim;
use an analysis worker. A manual ignored cost sample records local throughput
in the task research report rather than establishing a performance gate.

## Single-source pitch evidence

`analysis::PitchAnalyzer` implements end-anchored YIN steps 1–5 and pYIN's
first-dip threshold-prior rule. The O1–O19 synthetic suite checks raw
difference values against a direct oracle, pitch/voicing, Beta masses and
hand-built candidate distributions, RMS, sample clocks, reset, input errors,
gain and chunk invariance, and allocation-free first/steady pushes.

On the recorded Windows build, the 50-frequency × 3-phase × 2-rate sweep
measured maximum errors of 0.064 cents (sine), 0.810 cents (harmonics below
fs/4) and 2.690 cents (below fs/2), within 0.25/1.5/5-cent bounds. All 600
seeded white-noise frames were unvoiced. These are synthetic measurements,
not real-recording accuracy. The threshold probability is uncalibrated;
there is no level gate, predominant-melody extraction or HMM/Viterbi tracker.
The approximate reference is `end_sample-(W+period_samples)/2`, not frame end.

---

## Audio Quality

`audio_quality_measurements` generates synthetic f64 signals, runs them through
this crate's processor modules, and analyzes the rendered buffers numerically.
This is native-rendered-buffer evidence, not analog output capture: no audio
device, OS mixer, DAC/ADC loopback, or microphone is involved, and it does not
replace listening tests.

### Loudness

| Metric | Result |
| --- | ---: |
| `LoudnessMeter` integrated parity vs direct `ebur128` | 0.000000 LU |

The benchmark also includes an optional EBU Tech 3341/3342 expected-value
corpus check. It is skipped unless the `libebur128/test` reference vectors are
present (they are not bundled with this crate); the deterministic
`LoudnessMeter` parity fixtures above always run. Text and JSON summaries
report the skipped count explicitly.

Dynamic loudness low-volume compensation measures **+8.41 dB at 40 Hz** and
**+2.83 dB at 3 kHz**.

### True Peak

| Metric | Result |
| --- | ---: |
| Limiter output ceiling from a +5.11 dBFS transient | −1.00 dBFS |
| Limiter below-threshold THD+N | −253.9 dB |
| True-peak mode, intersample-stress output (input +0.10 dBTP / −3.01 dBFS) | −1.00 dBTP |
| Sample-peak mode, same input (never engages) | +0.10 dBTP |

`PeakLimiter` defaults to 4x-oversampled intersample (true-peak) detection: on
an intersample-stress signal whose sample peak sits below the ceiling but whose
true peak is +0.10 dBTP, true-peak mode pulls the output to −1.00 dBTP while
the legacy `LimiterMode::SamplePeak` leaves it untouched at +0.10 dBTP. Full
output-chain enforcement is covered under [Full-chain validation](#full-chain-validation).

### Resampling

| Metric | Result |
| --- | ---: |
| Resampler THD+N, 44.1 kHz to 48 kHz | −187.0 dB |
| Passband max deviation, 20 Hz to 18 kHz | 0.0013 dB |
| 20 kHz resampler gain | −0.0062 dB |
| Worst fitted alias attenuation, 96 kHz to 48 kHz | −290.2 dB (quick; the full workload measures −297.4 dB, both near the analyzer's −296 dB numeric floor) |

The rows above measure the native SoXR (SoX VHQ) backend (`features = ["soxr"]`).
The pure-Rust rubato backend, which the default feature set selects, passes the
same 27 quick-run quality gates on this machine; that bench explicitly requests
UltraHigh, while route-specific tests separately enforce the High half-band's
20 kHz gain, THD+N, interpolation images, lifecycle, and zero-allocation
contracts. Representative same-machine UltraHigh deltas (rubato column from
the 2026-07-25 one-sub-chunk FFT run; the previous UltraHigh sinc route
measured −216.2 dB THD+N and −208.1 dB alias attenuation):

| Metric | SoXR (opt-in) | rubato (default) |
| --- | ---: | ---: |
| Resampler THD+N, 44.1 kHz to 48 kHz | −187.0 dB | −204.9 dB |
| Passband max deviation, 20 Hz to 18 kHz | 0.0013 dB | 0.0000 dB |
| 20 kHz resampler gain | −0.0062 dB | −0.0017 dB |
| Worst fitted alias attenuation, 96 kHz to 48 kHz | −290.2 dB | −290.5 dB |

### EQ

The 10-band IIR biquad `Equalizer` target-response error at +6 dB is
**0.0000 dB max** at the 62 Hz, 1 kHz, and 8 kHz reference points. FIR EQ
design behavior (offline cost, phase modes, absolute gain preservation) is a
contract, documented under [Behavioral Contracts](#behavioral-contracts).

### Nonlinear DSP & listening rows

| Metric | Result |
| --- | ---: |
| Saturation threshold max jump / first-derivative mismatch | 1.416e-6 / 3.610e-4 |
| Saturation alias-energy reduction, Direct vs `Oversampled4x` Tube stress | +16.3 dB |
| Bauer crossfeed low/high levels (80 Hz / 2 kHz) | −17.73 / −27.27 dB |
| Bauer crossfeed low-minus-high separation | +9.54 dB |
| Crossfeed mix-change continuity delta | 0.000e0 (vs 5.762e-3 for a reset simulation) |
| Noise-shaper −140 dBFS changed fraction / non-finite stress outputs | 1.000 / 0 |

The saturation threshold uses a 0.05-full-scale C1 soft knee shared by the
direct, oversampled, and high-pass-exciter paths. The alias probe drives an
11 kHz Tube waveshaper and fits folded above-Nyquist harmonics. In the current
quick run, `Oversampled4x` reduced the aggregate fitted alias energy from
−15.09 dBFS to −31.42 dBFS at equivalent drive/mix settings.

The crossfeed follows the libbs2b-style low-pass/high-boost Bauer topology with
overload-prevention gain. `mix` is a dry-to-reference strength, and mix/cutoff
updates ramp over about 10 ms without clearing filter history. These listening-DSP
rows are synthetic probes after settling; they validate target response/effect
size and parameter-change continuity, not external listening-test or analog
output evidence.

The noise shapers (`NoiseShaper`) continuously dither every finite input,
including exact digital silence, and clamp to the signed target-bit range;
NaN/Inf clears only the affected channel history and returns zero. Shaping
redistributes quantization error rather than lowering broadband noise: the
curves strongly reduce the 2–6 kHz band while pushing energy into 14–18 kHz,
for up to a +34.8 dB ear-band advantage over flat TPDF dither.

### Parameter transition continuity

Every field of every in-scope `Atomic*Params` snapshot is stepped mid-stream and
measured for the discontinuity it introduces. 34 cases: 23 gated, 11 report-only.

| Metric | Result |
| --- | ---: |
| Worst gated excess step, EQ band gains (10 bands) | 4.81e-4 (bound 3.09e-3) |
| Worst gated excess step, all 23 gated cases | 1.53e-3 (`saturation_input_gain_db`, bound 1.12e-2) |
| Tightest gated margin | `crossfeed_cutoff_hz`, 1.37x |
| Unsmoothed continuous parameters | 0 |
| Cases whose latency shifts across the step | 3 (report-only) |

Each case runs the same probe three times through one adapter: **A** holds the
pre-step value, **B** publishes the step at a block boundary, **C** holds the
post-step value from construction so it is fully settled.

- `authority = max |C − A|` over the settled tail — how far the output has to
  travel. Below 1e-6 the probe has no authority over the field and the case is
  reported `skipped`, never a silent pass.
- `excess_step = max(0, |ΔB| − max(|ΔA|, |ΔC|))` per sample pair. Subtracting
  *both* steady runs' own slew is what separates the parameter step from the
  signal's natural motion. At 16 kHz a −12 dBFS tone already moves 1.226 per
  sample, so a raw first-difference threshold would be meaningless there; that
  case measures excess 0.0, correctly reporting that the step is entirely hidden
  inside the carrier's own slew.
- `bound = authority / documented_ramp_frames × 8`, derived from each
  processor's documented smoothing window (`EQ_SMOOTH_SAMPLES`,
  `PARAMETER_RAMP_MS`, `SATURATION_PARAMETER_RAMP_MS`,
  `SATURATION_TRANSITION_FRAMES`, the limiter attack ramp,
  the volume smoother) rather than pinned to observed output.

**What this does not prove.** These are synthetic single-tone probes at one
sample rate and one block size, not listening evidence, and a bounded
per-sample step is not the same as an inaudible transition. Specifically:

- The bound models a *linear* ramp of the output level. A parameter that ramps
  its filter coefficients instead (`crossfeed_cutoff_hz`) moves the output
  non-linearly during the ramp, which is why its margin is the tightest at
  1.37x; the safety factor absorbs the mismatch rather than modelling it.
- Three fields change the processor's reported latency across the step, so their
  two steady runs are on different timelines and `authority` measures that phase
  offset rather than a level change. They are reported with the shift stated and
  never gated: `saturation_armed` (+4 frames), `limiter_mode` (−13),
  `limiter_enabled` (+493).
- The noise-shaper rows compare independently dithered runs. Dither is
  per-sample random, so `excess_step` there can exceed `authority`, and the
  derived bound carries no meaning for a dithered quantizer. All three are
  report-only.
- `release_ms` sets a recovery rate, so it has no authority under a steady tone.
  It is probed with a burst (2048 frames over the ceiling, 6144 under) so
  release governs an observable recovery slope.

**Saturation smoothing (2026-09-06).** The realtime adapter ramps `drive`,
`threshold`, `mix`, input/output gain, and the high-pass coefficient over 10 ms
in source frames. Gains follow a dB trajectory; standalone core setters still
apply immediately. The six rows now gate against 480-frame bounds at 48 kHz.
The same probes failed all six gates against the pre-fix implementation, then
passed after smoothing. Input gain excess fell from 0.554 to 0.00153.

The A/B/C endpoint envelope does not bound every intermediate nonlinear
waveform. Threshold uses a slow 11 Hz probe; mix uses 110 Hz so the delayed
source has a nonlinear residual at the update boundary; cutoff uses 125 Hz
with zero threshold, drive 1, and mix 1. Faster carriers can violate the
endpoint envelope even with correctly ramped parameters. These fixtures are
regression probes, not general audibility bounds. An independent direct-core
oracle separately checks the six ramp trajectories, retargeting, channel
coherence, and 44.1/48/96 kHz operation.

A mid-stream `armed` update is refused even when processing began in hard
bypass. Its row remains report-only because the independently settled A/C
runs straddle the zero/four-frame setup latency; the running B stream keeps
its original timeline and measures zero excess.

### Convolution

Correctness: convolution results are validated against an overlap-save
reference (see [Behavioral Contracts](#behavioral-contracts) for routing
details). Realtime cost on the 2026-07-23 Windows pinned probe (logical core 2,
raised process/thread priority): the 65536-tap, 6-channel, 64-frame case
measured **16.74% p99** and **21.20% max** utilization of its 1.333 ms
deadline. The two pinned pre-change baselines measured 62.49–71.68% p99 and
78.74–82.73% max. Collect absolute max/p99 evidence on a quiet host:
externally loaded runs can still contain multi-millisecond scheduler pauses
even when affinity is fixed.

### Full-chain validation

The full output-chain true-peak probe is enforced as a gate
(`full_output_chain_worst_true_peak`, run with `--enforce` in CI). In the
current quick run the worst full-chain output true peak is **−1.000 dBTP**
with zero over-limit points across the probe corpus. Runs before the
2026-07-18 DSP lifecycle fixes measured −0.610 dBTP, 0.390 dB above the
−1 dBTP target; the gate guards exactly that failure mode.

In the offline render chain the limiter runs in the output-rate domain, after
any resampling, so only final quantization sits downstream of it (with its
derived output-ceiling guard). Full-output points also publish authoritative
rendered frames, algorithmic latency, retained semantic tail, and truncation
state from `RenderedOutput`; the default compensated timeline uses a
−120 dBFS pre-dither energy threshold, 250 ms continuous silence hold, and
30 s safety maximum for unknown or infinite tails.

---

## Realtime Safety

### Callback contract

`audio_callback_chain_perf` and `audio_callback_tail_perf` intentionally answer
different questions. The chain probe averages many callbacks into each trial,
which is suitable for steady-state throughput and historical median/p95
baselines. The tail probe retains one raw `Instant` duration per callback and
reports median/p95/p99/p99.9/max, the same percentiles as deadline utilization,
and missed-deadline count/rate. Quick mode records 4,000 callbacks for every
bypass/no-convolver/convolver scenario at 64/128/256/512 frames, so p99.9 is
backed by four observations rather than collapsing to one maximum.

The timed interval starts before copying the synthetic stereo input into the
preallocated callback buffer and ends after `DspChain::process` plus an output
`black_box`; fixture construction, warmup, work validation, and report I/O are
outside it.

### Deadline model

A case deadline is `frames / 48,000 Hz`, and a callback is counted as missed
only when its retained duration exceeds that deadline. Full and heavy modes
retain 20,000 and 100,000 callbacks per case respectively; use them for deeper
machine-local evidence rather than routine shared CI.

### Tail latency

On the 2026-07-25 Windows pinned callback-tail candidate (4,000 callbacks per
case), at 512 frames: active DSP without convolution measured **72.8 μs p99**,
**104.9 μs p99.9**, and **419.5 μs max**; the active chain with the 256-tap
convolver measured **94.5 μs p99**, **113.1 μs p99.9**, and **144.4 μs max**.
All 48,000 callbacks in the complete matrix met their modeled deadlines. These
are same-machine, scheduler-inclusive observations, not device-callback or
cross-machine claims.

Unpinned callback-tail runs are report-integrity gates, including on shared
CI. Strict callback-tail timing comparison is Windows-only and requires both
reports to use `--pinned` with the same verified affinity/priority state.
Sub-microsecond bypass tails remain report-only because a 100 ns timer tick
can look like a 50% relative change; their raw samples and missed deadlines
are not trimmed or hidden. Processor affinity and elevated priority reduce
migration and ordinary contention, but they cannot exclude interrupts, DPC
activity, frequency changes, or other scheduler noise; those events remain in
the raw distribution.

### Allocation behavior

The callback path performs no allocation, locking, I/O, logging, or
panic-based control flow; allocation evidence is enforced by
`audio_lifecycle_memory_perf` (see [Performance](#performance)) and by
route-specific zero-allocation tests for the resampler and convolution paths.
Its allocation rows count only operations routed through Rust's global
allocator; native allocations that bypass it (e.g. inside libsoxr) are not
estimated by the crate-owned accounting.

### Lock-free control

The atomic parameter snapshots (`AtomicEqParams`, `AtomicVolumeParams`, and the
rest) are the mechanism for pushing parameter changes into the audio callback
without locks: control threads publish, the callback reads one coherent
generation snapshot per buffer. The measured cost (~7 ns per callback) is an
exploratory machine-local probe and is reported under
[Exploratory Measurements](#exploratory-measurements), not as a CI gate.

---

## Performance

### Processing budget model

For a 512-frame buffer at 48 kHz (about 10.7 ms of audio), even the heaviest
chain measured here uses well under one callback period:

```text
callback budget ≈ 10,666.7 μs (512 frames @ 48 kHz)
        │
        ├── DSP alone         51.5 μs   → 0.48% of budget (p95 util 0.51%)
        └── DSP + convolution 61.9 μs   → 0.58% of budget (p95 util 0.60%)
```

Per-sample/per-buffer cost of the DSP and resampler paths at a 512-frame
buffer. These exclude the decoder and the OS audio device write; they measure
only the in-crate processing.

| Path | Per sample | Per 512-frame buffer | Evidence |
| --- | ---: | ---: | --- |
| Isolated `SaturationQuality::Oversampled4x` Tube saturation | 22.9 ns | 23.4 μs | seven-trial quick median at 512 frames (2026-07-22); 24.0% below the compatible 30.1 ns fixed-dispatch baseline |
| DSP chain, no convolver (volume, EQ, `SaturationQuality::Oversampled4x`, Bauer crossfeed, convolver slot empty, dynamic loudness, peak limiter, noise shaper) | 50.3 ns | 51.5 μs | seven-trial quick median (2026-07-23); p95 callback utilization 0.51% |
| DSP chain with convolver and `SaturationQuality::Oversampled4x` | 60.4 ns | 61.9 μs | seven-trial quick median (2026-07-23); p95 callback utilization 0.60% |

#### Per-stage share of the callback chain

Which stages the 50 ns/sample above is actually spent on. Measured on one host
by holding a single chain object and bypassing exactly one stage at a time
through its public atomic parameter block, so every row shares the same stage
order, buffer, and allocation state; stage cost is (all stages on) minus (that
stage bypassed), median of 9 interleaved trials at 512 frames.

| Stage | Cost | Share of chain |
| --- | ---: | ---: |
| Saturation (Tube, `Oversampled4x`) | 19.24 ns/sample | 39.4% |
| PeakLimiter | 13.73 ns/sample | 28.1% |
| Equalizer (10 bands) | 9.11 ns/sample | 18.6% |
| NoiseShaper | 4.02 ns/sample | 8.2% |
| DynamicLoudness | 2.55 ns/sample | 5.2% |
| Crossfeed | 1.78 ns/sample | 3.6% |
| Volume | 0.20 ns/sample | 0.4% |
| Convolver, 256 taps/channel (measured separately) | 7.58 ns/sample | +15.5% |

The all-on chain measured 48.85 ns/sample on that host, consistent with the
50.3 ns row above, and an all-on control remeasured last drifted −1.0%. The
stage costs sum to 103.6% of the total rather than 100%: bypassing a stage also
removes its share of per-stage buffer traversal, so the deltas overlap slightly.
Read these as shares, not as an exact additive decomposition.

Saturation leads because `Oversampled4x` runs the waveshaper at 4x rate behind a
33-tap decimation FIR, so each output sample carries four nonlinear evaluations.
The absolute numbers stay far from the deadline: the full chain uses 0.47% of the
10,666 μs budget at 512 frames.

**4x symmetric FIR update (2026-11-28).** The 33-tap decimator now folds its
near-symmetric coefficient pairs into four independent accumulators. The 2x
path and saturation transfer remain unchanged. On the same Windows x86_64
Intel Core i5-12500H with `rustc 1.99.1`, the full 7,500-iteration × 9-trial
callback comparison reduced isolated 4x median cost by 32.9%, 33.2%, 24.6%, and
16.8% at 64/128/256/512 frames. At 512 frames, the active chain median changed
from 121.29 to 99.88 ns/sample without convolution and from 141.07 to 133.83
ns/sample with convolution. The corresponding p95 deadline utilization did not
regress. The enforced quality probe remained 50/50, with alias reduction at
16.3236 dB and wanted-fundamental delta at +0.3512 dB, unchanged from the
pre-fold report within measurement precision. Raw same-host reports are in
`.trellis/tasks/11-27-saturation-symmetric-fir-optimization/research/`.

A user-authorized [7/6] Padé approximation for the 4x Tube `tanh` path passed
all 50 quality gates, with no material change to alias reduction or fundamental
response. Its full callback run failed the required isolated improvements at
three of four frame sizes and active-chain limits, so the exact `tanh` path was
retained. The measurements are recorded alongside the FIR experiment.

### Resampling

Streaming cost (512-frame stereo buffers); the two project backends come from
separate core-pinned heavy builds, so their absolute values are informative
but not a controlled AB comparison. Each project's strict claim uses the raw
upstream control from its own run (see
[Resampler performance & Pareto updates](#resampler-performance--pareto-updates)).

| Case | SoXR (opt-in) | rubato selected route (default) |
| --- | ---: | ---: |
| 44.1 kHz to 48 kHz, ns/input sample (μs/input buffer) | 8.57 (8.77 μs) | 8.18 (8.38 μs) |
| 48 kHz to 44.1 kHz, ns/input sample (μs/input buffer) | 7.42 (7.60 μs) | 7.03 (7.19 μs) |
| 48 kHz to 96 kHz, ns/input sample (μs/input buffer) | not rerun in the strict control | 5.15 (5.27 μs; p95 6.32) |

#### Subsystem cost on one scale

The tables in this section were each measured on their own host, so they cannot
be compared with one another. This one exists to answer "what costs the most":
every row was measured in a single run on one host, in ns per input sample, with
512-frame stereo blocks and the default (rubato) backend.

| Subsystem | Per sample | Per 512-frame buffer |
| --- | ---: | ---: |
| Full callback DSP chain (all stages active, no convolver) | 48.85 ns | 50.0 μs |
| `LoudnessMeter::process` | 17.65 ns | 18.1 μs |
| `TruePeakDetector::process`, contiguous | 9.53 ns | 9.8 μs |
| Resampler 44.1→48 kHz, High/Linear | 7.10 ns | 7.3 μs |
| Resampler 48→44.1 kHz, High/Linear | 6.49 ns | 6.6 μs |
| Resampler 48→96 kHz, High/Linear | 5.57 ns | 5.7 μs |
| `SpectrumAnalyzer::analyze`, 1,024-point | 2.32 ns | 2.4 μs |

Against the 10,666 μs callback budget at 512 frames, the heaviest row here is
0.47%. Nothing in the realtime path is close to the deadline; the expensive
operations in this crate are the offline ones (see
[AutoMix cost breakdown](#automix-cost-breakdown), four orders of magnitude
above any row here) and setup-time IR design (see
[Reusing FFT plans instead of rebuilding planners](#reusing-fft-plans-instead-of-rebuilding-planners-2026-08-13),
where a single `set_band` call once cost more than ten full callbacks).

This table is report-only: single host, no pinning, not a regression gate. The
resampler rows here are lower than the strict-control table above because that
table comes from a different, core-pinned host; do not mix them.

`audio_resampler_matrix_perf` measures `StreamingResampler::process_checked`
across an intentional rate/quality/phase/channel set, plus construction
(`StreamingResampler::with_quality`) cost. It complements
`audio_resampler_streaming_perf` (default High/Linear path only) and does not
replace it. Quick mode is a fixed decision set (primary rates,
High/Standard/UltraHigh, Linear+Minimum, stereo+5.1, setup cost). Full/heavy
expands rates and quality ladders without a pure cartesian product. Build soxr
(default features) or rubato-only (`--no-default-features --features rubato`);
backend is recorded in case keys and environment features so baselines cannot
be mixed silently. Still excluded: decoder, device write, full DSP callback
chain, offline render chain (see the report `excludes` array), and exhaustive
pathological rate pairs.

### Convolution

| Path | Per sample | Evidence |
| --- | ---: | --- |
| `FFTConvolver` alone, 256-tap IR, stereo | 9.39 ns | seven-trial pinned quick median (2026-07-23) |
| FIR EQ apply, 511-tap IR via `FFTConvolver`, stereo | 10.9 ns (11.2 μs/512) | seven-trial quick median (2026-07-23); versioned `audio_fir_eq_perf --quick` report |

On 2026-08-13 `OverlapSaveConvolver` moved from a complex `rustfft` transform to
a real-input `realfft` transform, matching what `PartitionedConvolver` already
did. The absolute figures above predate that change and were taken on a quieter
machine, so they are left as recorded; the improvement was measured as a paired
A/B on one host instead, with interleaved `--quick` runs per side:

| Case | Change |
| --- | ---: |
| `FFTConvolver` throughput, `--quick --pinned`, every IR from 256 to 65,536 taps, 2 and 6 channels | −10% to −54% per sample (28 of 28 cases faster) |
| FIR EQ apply, 511-tap, stereo | −29% per sample |
| FIR EQ apply, 1,023-tap, stereo | −37% per sample |
| FIR EQ regeneration, 511 to 2,047 taps, linear and minimum phase | −6% to −35% per rebuild |

Convolver spectral storage also halves, from `fft_size` complex bins to
`fft_size / 2 + 1`.

### Decoder

`audio_decoder_perf` creates one byte-stable 12-second stereo PCM16 RIFF/WAVE
fixture before any timed region. It times local source open, container probe,
decoder build, first borrowed PCM, steady borrowed decode, coarse seek, and
seek-to-first-PCM separately. Every report records the complete fixture format,
length, and content hash; validates decoded frame count, finite output, packet
count, and output hash; and reports exact crate-owned `f64` staging capacity.
Its allocation rows count only operations routed through Rust's global
allocator. Symphonia or system/native storage that bypasses that allocator is
not estimated.

On the 2026-07-26 Windows/x86_64 final quick verification run, the warm local
PCM fixture produced these medians:

| Decoder phase | Median | Additional evidence |
| --- | ---: | --- |
| Local source open | 27.31 μs | warm filesystem cache; file open only |
| Container probe | 9.79 μs | 18,432-byte fixed decoder staging requirement |
| Decoder build | 9.19 μs | 23,328 retained Rust setup bytes in the measured scope |
| First borrowed PCM | 7.43 μs | non-empty, finite decoder-owned packet |
| Steady borrowed decode | 19.79 ns/frame | 50.52 million frames/s; 1052.5x realtime factor |
| Coarse seek command | 2.40 μs | raw 24-sample quick distribution includes p99/max |
| Coarse seek through first PCM | 9.00 μs | seek plus a validated non-empty packet |

These values are PCM/WAV, warm-cache, local-source evidence. Compressed-codec
and gapless behavior remains visible in `audio_gapless_comparison_perf`; cold
disk, live HTTP, cancellation responsiveness, and end-to-end playback are not
implied by the table.

### Components

`audio_component_perf` supplies dedicated timing for all previously uncovered
public component families. Its default-feature quick report has 18 cases:
SpectrumAnalyzer (legacy 1,024/4,096 FFT plus single-tier and multi-resolution
streaming push), Downmixer (5.1/7.1 to stereo),
LoudnessMeter (512/4,096 frames), contiguous and strided TruePeakDetector,
AutoMix Head/Full, RingBuffer write/read/advance, and five in-memory
LoudnessDatabase operations. The Rubato-only feature set reports 13 cases and
records LoudnessDatabase as explicitly excluded because `loudness-db` is not
compiled. The JSON retains every case and raw trial.

The `fixed_work_v2` sampling protocol (2026-09-06) uses 11/21/41 ordinary
trials and 7/11/21 AutoMix trials in quick/full/heavy mode. Before each case,
at least two complete passes run on separate state for a minimum 100 ms
warmup budget, including setup and validation. None of those passes enters
the reported distribution. Fixed work per trial is longer; quick database
open averages 128 opens with destruction after timing, and batch upsert
averages 16 independent 128-row inserts into pre-created empty databases.
Single-upsert repetitions preserve the original per-database operation
counts, so the insert/update mix is not changed by repeating a group.

Windows runs can use `--pinned --pin-core 2`. The JSON records the verified
processor group, affinity mask, process priority, and thread priority in
`conditions.pinned_scheduling`. Choose an appropriate logical core for the
machine; affinity does not prevent interrupts, shared-core contention,
frequency changes, or thermal throttling. It does not alter the OS power plan.
Each case also reports minimum/median timed milliseconds and relative median
absolute deviation (`100 * median(abs(sample - median)) / median`). This is
dispersion evidence, not a confidence interval or an exemption from the gate.

Sampling protocol and scheduling state participate in baseline compatibility.
Old reports remain readable but are rejected before sampling or calculating
regressions. The 10% median limit is unchanged. Historical failed gates remain
unresolved; a new-protocol baseline cannot close an old-protocol regression.
For local noise checks, build once with `--locked`, repeat the same executable
in separate processes, and retain all reports. For code comparisons, apply
the same harness and build settings to both revisions and alternate the
binaries; compare both within-run dispersion and independent process medians.

On the 2026-09-06 Windows/Intel Family 6 Model 154/rustc 1.93.1 host,
five rotating runs per configuration gave the following descriptive results.
Process span is `(max - min) / median` of the five process medians; both
columns below then take the median across the 18 cases.

| Configuration | Process span | Within-run relative MAD |
| --- | ---: | ---: |
| Previous quick protocol, unpinned | 16.27% | 2.59% |
| `fixed_work_v2`, unpinned | 23.06% | 4.22% |
| `fixed_work_v2`, pinned to logical core 2 | 6.70% | 1.08% |

The combined protocol and scheduling change reduced process span in 16/18
cases on this host; longer sampling alone did not improve overall stability.
Six pinned cases still had process span above 10%, and four of the 72 pinned
case comparisons against their first run failed the unchanged median gate.
Quick took about 12.8 seconds pinned versus 0.69 seconds previously (excluding
compilation). This is a local noise characterization, not a regression verdict
between code revisions. Temperature, frequency, and background load were not
traced; the existing Balanced power plan was retained.

```powershell
cargo bench --locked --bench audio_component_perf -- --quick --pinned --pin-core 2 --enforce --out target/bench-reports/components-v2.json
cargo bench --locked --bench audio_component_perf -- --quick --pinned --pin-core 2 --enforce --baseline target/bench-reports/components-v2.json --out target/bench-reports/components-v2-repeat.json
```

Representative medians. The `As of` column matters: two later changes moved
some of these, so a single date would misrepresent the table. Rows marked
2026-08-13 were re-measured on a different host than the 2026-07-26 rows, so
compare within a row, not across the table.

| Case | Median | As of | Note |
| --- | ---: | --- | --- |
| SpectrumAnalyzer, 1,024-point | ~4.5 ns/sample | 2026-08-13 | was 5.05 ns/sample before the `realfft` migration below |
| SpectrumAnalyzer `push`, 4,096-point single tier, 512-sample input | 13.8 ns/input-sample | 2026-09-05 | 75% overlap, default 30/250 ms smoothing, 96 bands; construction and warm-up excluded; latest seven-trial median; was 18.02 ns/input-sample on 2026-09-03 (−23.6%) |
| SpectrumAnalyzer `push`, 4,096-point tiers at ÷1/÷4/÷16 (effective 4,096/16,384/65,536), 512-sample input | 17.3 ns/input-sample | 2026-09-05 | 75% overlap, default 30/250 ms smoothing, 128 bands; all tiers primed before timing; latest seven-trial median; was 35.31 ns/input-sample on 2026-09-03 (−51.0%); repeated quick runs measured 15.4–17.3 ns/input-sample; polyphase decimation reduces memory from ~3.5 MB to ~0.5 MB per analyzer |
| Downmixer, 5.1 to stereo | 4.72 ns/frame | 2026-07-26 | unchanged since |
| LoudnessMeter, 4,096-frame blocks | ~14 ns/input-sample | 2026-08-13 | was 42.37 ns/input-sample before the metering change below (−67%) |
| LoudnessMeter, 512-frame blocks | — | 2026-08-13 | −92% from the same change; see the paired A/B table below |
| TruePeakDetector, contiguous | 9.96 ns/sample | 2026-07-26 | unchanged since; independently reproduced at 9.53 ns/sample on the 2026-08-13 host |
| AutoMix Head / Full | 54.42 / 108.18 ms | 2026-07-26 | 12 s fixture, 5 s window; superseded by the window caching below (−27.3% / −20.5% on the 2026-08-13 host) — see [AutoMix cost breakdown](#automix-cost-breakdown) |
| LoudnessDatabase, 128-row batch upsert | 8.08 μs/row | 2026-07-26 | `loudness-db` only |

The spectrum push deltas compare compatible seven-trial quick reports on
Windows/x86_64, Intel Family 6 Model 154, rustc 1.93.1. The pre-change JSON is
retained under the archived `09-02-spectrum-analyzer-streaming` task; the final
2026-09-04 JSON is retained under
`09-04-spectrum-analyzer-decimated-low-tiers-and-push-overhead/research/`.
The archived pre-change report does not record a revision or dirty-state value,
so this is a compatible host/toolchain/features comparison rather than a
clean commit-to-commit provenance claim.
Both SpectrumAnalyzer cases were valid and improved. The repository-wide
`--enforce` command still exited 1 because the same run measured the unrelated
ITU Downmixer and LoudnessDatabase batch-upsert cases 19.0% and 17.0% above
their baselines; those failures are not attributed to this analyzer-only change.

The two changes referenced above are recorded next: the metering mode narrowing
and the `realfft` migration.

#### Metering mode narrowing (2026-08-13)

`LoudnessMeter` previously asked `ebur128` for `Mode::all()` — which enables that
crate's own true-peak and sample-peak detectors, neither of which
this crate ever read, since it reports its own 4x polyphase FIR true peak — and
re-derived all four gating measurements inside every `process` call. Because
`ebur128`'s momentary and short-term readers rescan their whole 400 ms / 3 s
window per call, that cost was independent of the block just ingested and
dominated small blocks. The mode is now `I | LRA | HISTOGRAM` and the gating
readers query the backend on demand. Measured as a paired A/B on one host, with
interleaved `--quick` runs per side:

| Case | Change |
| --- | ---: |
| Loudness meter `process`, stereo, 512-frame blocks | −92% per input sample |
| Loudness meter `process`, stereo, 4,096-frame blocks | −67% per input sample |

`HISTOGRAM` is load-bearing and must stay enabled: `I | LRA | HISTOGRAM` is
bit-identical to `Mode::all()` across integrated, short-term, momentary, and
range, while dropping `HISTOGRAM` shifts integrated loudness by a few
millibels. `narrowed_mode_matches_mode_all_bit_for_bit` pins that equivalence
against a level-stepped fixture chosen so loudness range is non-zero.

#### Real-valued FFT call sites (2026-08-13)

The spectrum analyzer, the AutoMix spectral-flux accumulator, and the FIR EQ's
linear-phase IR design all fed real-valued data through complex `rustfft`
transforms and then read only half the result. They now use `realfft`, which was
already a dependency for the convolvers and the spectral resampler, so no
dependency changed.

Measured as interleaved paired A/B `--quick` runs on one host. Each table keeps
an **unchanged** case as an in-run control, because host drift over these runs
was comparable to some of the effects being claimed:

| Case | Change | Role |
| --- | ---: | --- |
| Spectrum `analyze`, 1,024-point / 64 bins | −12.4% per input sample | changed |
| Spectrum `analyze`, 4,096-point / 96 bins | −23.9% per input sample | changed |
| Downmixer 5.1→stereo, 512 frames | +2.2% | control |
| Downmixer 7.1→stereo, 512 frames | +0.7% | control |
| FIR EQ regeneration, linear phase, 511 taps | −7.1% | changed |
| FIR EQ regeneration, linear phase, 1,023 taps | −14.2% | changed |
| FIR EQ regeneration, linear phase, 2,047 taps | −16.7% | changed |
| FIR EQ regeneration, minimum phase, 511/1,023/2,047 taps | +2.3% / +5.6% / +4.9% | control |

The minimum-phase control moved *against* the linear-phase result across the
same runs, which is the reason for reporting it: the linear-phase gain is larger
than, and opposite in sign to, the drift affecting untouched code beside it.

AutoMix is deliberately **not** claimed as an improvement. An isolated harness
puts the accumulator itself at 1.02–1.08x faster, but interleaved end-to-end
AutoMix runs came out at −4.1%, +1.0%, and +1.0% — decode dominates that case,
so the transform change does not surface. A single non-interleaved pair had
suggested a 4.7% regression, which the interleaved runs identified as host
drift.

The change also removes a per-hop allocation: the accumulator previously called
`rustfft`'s `process`, which allocates scratch on every call, once per 512-sample
hop for the whole analyzed window. This is offline analysis, not the callback
path, so it was never a realtime-safety violation.

`fir_design.rs` keeps its complex transforms. Its real-cepstrum factorization
exponentiates a complex spectrum between the transforms, so the intermediate is
genuinely complex-valued and carries the Hilbert phase in its imaginary part;
only the endpoints are real. Equivalence to the previous formulation is pinned
by `spectrum_analyzer_matches_legacy_reference`,
`linear_phase_ir_matches_complex_reference_formulation`, and
`spectral_flux_matches_complex_reference_formulation`, each of which keeps its
oracle expressed as a complex FFT. Those comparisons use explicit relative
tolerances rather than bit-equality, since the two transforms fold the same sums
in a different order; observed agreement is ~1e-16 relative for the `f64` paths.

#### Reusing FFT plans instead of rebuilding planners (2026-08-13)

`FftPlanner::new()` returns an *empty* cache, so planning a transform repeats a
prime factorization, an algorithm selection, and a twiddle-factor precomputation
every time. Three call sites built a fresh planner on every call. At 8192 points,
`plan_fft_inverse` measured **171.3 us** from a cold planner against **0.072 us**
from a warm one. A planner also shares work across directions: cold
`inverse(8192)` is 392 us and a following `forward(8192)` only 271 us, so the
previous split between `minimum_phase_prototype` and
`minimum_phase_from_log_magnitude` planned the same size twice from two cold
caches.

The affected path is not only setup. `FirEq::regenerate_ir` runs on every
`set_band`, `set_bands`, `set_sample_rate`, `set_num_taps`, and `set_phase_mode`
— i.e. once per EQ slider movement. Interleaved before/after, three reps, median
of 9 trials each:

| Case | Change | Role |
| --- | ---: | --- |
| `FirEq::set_band`, 255 taps, linear / minimum | −42% / −56% | changed |
| `FirEq::set_band`, 511 taps, linear / minimum | −47% / −40% | changed |
| `FirEq::set_band`, 1,023 taps, linear / minimum | −25% / −51% | changed |
| Linear-phase resampler setup (no minimum-phase work) | −2% | control |

Every EQ case improved in every rep, with per-rep deltas spanning −16% to −68%
and no sign flips, while the control stayed inside −2..−5%.

Resampler setup is **not** claimed as an improvement. Collapsing two cold
planners into one is real in principle, but per-rep deltas for `48->192k High`
were −24%, −20%, +9%, and setup spread reached over 50% in an earlier attempt;
this host cannot resolve that effect at the sample size used.

The plan cache is owned by its user rather than kept in a global or
thread-local. `FirEq::new(f64, usize)` is public API with a caller-chosen,
unbounded `num_taps`, so a process-wide cache keyed by transform size would be a
caller-driven unbounded memory growth path.

Caching a plan is a pure performance change: `rustfft` and `realfft` contain no
`Cell`/`UnsafeCell`, and `process(&self, ..)` keeps all mutable state in
caller-supplied buffers, so a plan is read-only and a cache-hit plan was measured
to produce **bit-identical** output. `repeated_regeneration_is_bit_identical_to_a_fresh_instance`
and `interleaved_tap_counts_do_not_cross_contaminate_cached_plans` pin that with
exact equality rather than a tolerance; the latter was verified to fail when the
cache ignores its size key.

The FFT trait objects do not declare `RefUnwindSafe`, but that private detail
must not narrow `FirEq`'s stable public auto traits. `FirEq` wraps only its plan
cache in `AssertUnwindSafe`: the plans are read-only during transforms, cache
mutation requires `&mut FirEq`, and the exact-output tests above show reuse is
not logical state visible through a shared reference. Keeping the assertion at
the field rather than implementing traits for the whole type means future
unrelated fields still participate in compiler derivation. A compile-time test
pins `FirEq: Send + Sync + UnwindSafe + RefUnwindSafe`.

Note for anyone re-measuring: this code path needs the rubato backend, i.e. the
default feature set or `--no-default-features --features rubato`. Adding `soxr`
(including via `--all-features`) routes around it entirely, because SoXR wins the
backend priority.

#### AutoMix cost breakdown

Historically, AutoMix was the most expensive single operation in the combined crate — four orders of
magnitude above any realtime row — so its composition is worth recording. It is
offline, bounded, and never runs on the audio thread.

Measured by subtractive layering over the same decoded stream, so every layer
does identical decode work: decode only, then decode plus each analysis stage in
turn. One 5 s window (the `max_analyze_time_sec` the component bench uses) of a
12 s 48 kHz stereo PCM16 fixture, median of 7 trials per layer.

| Cumulative layer | Total | Stage cost | Share |
| --- | ---: | ---: | ---: |
| Decode only | 0.80 ms | 0.80 ms | 5.9% |
| \+ `LoudnessMeter::process` | 9.10 ms | **8.30 ms** | **60.7%** |
| \+ envelope / filter accumulators | 9.93 ms | 0.82 ms | 6.0% |
| \+ spectral-flux FFT (1,024-point, 512 hop) | 13.68 ms | **3.75 ms** | **27.4%** |

The inner loop totals 13.68 ms against 14.35 ms for end-to-end
`analyze_automix` in Head mode, so source open, container probe, and finalize
account for the remaining 0.68 ms. Full mode measured 28.87 ms, 2.01x Head,
consistent with it analyzing a second window of the same size plus one seek.

Two stages dominate, and one of them splits further. A side probe running the
public `TruePeakDetector` alone over the same stream costs 5.37 ms including
decode, i.e. **4.57 ms of the meter's 8.30 ms is the 4x-oversampled true-peak
FIR**, leaving roughly 3.7 ms for `ebur128` ingest. That is *after* the metering
mode narrowing above; the true-peak detector is this crate's own code, not
`ebur128`'s.

The spectral-flux row was subsequently reduced; see
[Caching the spectral-flux window](#caching-the-spectral-flux-window-2026-08-13).

Scope: one host, one warm local PCM fixture, one channel layout. The realtime
factor was 348x for Head on that host. Compressed codecs shift the decode row
upward and were not measured here. These figures are report-only and are not a
regression gate.

#### Caching the spectral-flux window (2026-08-13)

The breakdown above put the spectral-flux FFT at 27.4% of the AutoMix inner
loop. Most of that was not the transform: `SpectralFluxAccumulator::process`
rebuilt its 1,024-point Hann window with 1,024 `cos()` calls on **every hop**,
although the window is a constant of `FFT_SIZE`. `SpectrumAnalyzer` already
stored its window in a field; AutoMix had simply never adopted that shape.

Isolated cost per 1,024-point hop, nine-trial median:

| Variant | Per hop | Per input sample |
| --- | ---: | ---: |
| `cos()` per hop | 7,840 ns | 15.31 ns |
| Cached window | 2,158 ns | 4.21 ns (−72.5%) |

End-to-end, measured as an interleaved A/B with decode + `LoudnessMeter` over
the same fixture as an in-run control, since that path is untouched:

| Case | Before | After | Change | Role |
| --- | ---: | ---: | ---: | --- |
| `analyze_automix`, Head | 16.32 ms | 11.87 ms | −27.3% | changed |
| `analyze_automix`, Full | 29.53 ms | 23.47 ms | −20.5% | changed |
| decode + `LoudnessMeter` | 9.28 ms | 9.57 ms | +3.1% | control |

The change is bit-exact, not merely close: each cached coefficient is the same
`f32` the inline expression produced, and `energy_profile` sum, BPM, and
integrated loudness were identical before and after.
`cached_hann_window_is_bit_identical_to_evaluating_it_per_hop` asserts that on
`to_bits()` rather than a tolerance, and was verified to fail when the cached
generator is given a plausible off-by-one (`FFT_SIZE` instead of
`FFT_SIZE - 1`). The pre-existing `legacy_spectral_flux` oracle still evaluates
the window inline and is left unchanged as the independent check.

Three true-peak optimizations were investigated in the same task and **rejected
on measurement**, recorded so they are not retried:

| Candidate | Measured | Why it fails |
| --- | ---: | --- |
| Symmetric coefficient folding (phase2 palindromic) | +0.0% | No gain, and changed the result on 2,753/4,096 windows |
| AVX2 + FMA across the three phases | +32.5% | Compiler already packs the multiplies (`mulpd` + `unpckhpd`) and keeps additions scalar to preserve summation order |
| `mul_add` accumulator chain | +1082% | Serialises the dependency chain |
| L1-bound early exit | +67% to +298% | Skip rate 0.0% on tonal audio: the bank's L1 norm is 1.864 > 1, so the bound can never beat a running maximum |

The L1 result is structural rather than tunable. A 12-sample window at 48 kHz
spans about a quarter cycle of a 1 kHz tone, so it almost always contains a
near-peak sample; with an L1 norm above 1, `max|window| * L1` therefore stays
above the running maximum. The 4x-oversampled true-peak FIR is left as it is.

### Lifecycle & memory

`audio_lifecycle_memory_perf` separates setup, reset, finish/drain, dynamic
Convolver ownership operations, and a bounded repeated lifecycle. Its 13-case
matrix keeps equal-rate setup/finish and timer-quantized ownership operations
visible while gating only seven stable timing cases against a compatible
baseline. The final SoXR quick run measured 457.5 μs active resampler setup,
381.9 μs reset, and 66.8 μs finish/drain for an 8,192-frame stereo input;
equal-rate setup/finish measured 112.0/4.1 μs and remain report-only.
Short/long Convolver setup was 28.4/353.5 μs, and the exact 255-frame short-IR
tail drained in 8.1 μs. Its five 128-cycle soak trials completed 640
publication/adoption/reclamation/quiescence cycles with zero retained Rust
bytes after each complete trial.

Persistent setup evidence on that run was 691,784 Rust bytes for the SoXR
resampler (691,672 bytes are exact adapter-owned working scratch), 53,008 bytes
for the 256-frame overlap-save Convolver, and 853,360 bytes for the 8,192-frame
partitioned Convolver. The SoXR number explicitly excludes libsoxr allocations
made outside Rust's global allocator; it is not process RSS. Rubato reports use
their own backend identity and report the public adapter working-buffer value
without inventing an opaque engine estimate.

Reset, finish, and audio-side Convolver adoption recorded zero Rust allocator
operations in their measured scopes. Publishing the one-tap ownership wrapper
retained 168 Rust bytes until adoption/retirement, and control-side reclamation
performed the corresponding seven deallocations. These rows describe ownership
movement, not a leak or a realtime-path allocation.

Rows on this page should be regenerated after changing the relevant processing
path.

---

## Behavioral Contracts

These sections document non-measurement contracts that the evidence above
depends on. They are not benchmark results; they are the behavior the
benchmarks and tests enforce.

### AutoMix analysis contract

The 2026-09-09 v9 top-2 invalid-fit fallback `fixed_work_v2` quick comparison
(Windows, core 2, default Rubato features, seven trials, 12-second PCM16
fixture, 5-second cap) measured
Head **17.2436 ms** and Full **31.3202 ms**. The same-machine v3 baselines were
16.4737/23.2425 ms, giving **1.047x/1.348x**, both within this task's 2x bar.
All 18 work-validity rows and comparisons passed the task's explicit 100%
regression allowance; the repository's ordinary 10% default remains unchanged.
No competing build/test ran during timing. Reports under the task's
`research/` directory are `tempo-v3-component-baseline.json` and
`tempo-v9-component.json`; earlier v4/v6/v7/v8 reports are retained too.
The report records the verified base revision and dirty state explicitly.
Head/Full relative MAD is 6.79%/1.21%. These are whole-analysis costs,
not a speedup claim.

AutoMix analysis schema version 4 (unreleased) sums linear FFT magnitudes into
unnormalized triangular bands (24 bands/octave, 27.5 Hz to min(16 kHz, Nyquist))
before log compression and positive one-frame flux. Its symmetric Hann FFT
size scales to the nearest power of two to `sample_rate * 1024 / 22050`,
bounded to 1024..8192, retaining approximately 46 ms of spectral context.
Flux timestamps account for the positive Hann slope and difference midpoint:
`(0.75*(fft_size-1) - 0.5*hop)/sample_rate`. Its observation rate is
`sample_rate / (sample_rate / 200).clamp(1, 512)`. A smoothed normalized ACF
with a tempo prior, sub-frame harmonic
refinement, dynamic-programming beats and constant-grid regression replaces
integer-lag quantization. The second-highest ACF candidate is tried only when
the first cannot form a valid grid, with identical rejection rules. BPM is
rounded to 0.01 only at the output boundary.
`first_beat_pos` is beat phase, not a downbeat. The new nullable
`beat_grid_stability` measures the fitted grid's residual; cut snapping uses
individual beats only when stability >=0.80 and confidence >=0.35. Cached v3
analysis must be recomputed before using those semantics. The coordinated
S1/S2 Structure implementation is now integrated in this checkout; v4 remains
unreleased and the music-accuracy acceptance below remains unmet.

The 2026-10-07 S1/S2 contract uses sustained RMS evidence: sound latches after
at least 100 ms at/above -48 dBFS, silence after at least 2 s at/below -54 dBFS.
The dead band retains the current state and interrupts an unconfirmed run.
Fades and outro share the same boundary result, and head/tail windows never
bridge unanalyzed audio. Counts round up using the actual PCM/bin cadence,
including 11025 Hz with 220-frame bins. A partial final bin cannot complete a
duration threshold; its RMS can prevent false EOF silence. Continuous sound
ending at 4.005 s retains that physical end instead of truncating to 4.000 s.
At actual EOF, a shorter trailing silent run can end already-latched sound
when the partial bin is absent or silent; a silent partial alone can also
establish that final boundary, but cannot establish a new sound run.

Drop evidence requires complete 2 s reference, 4 s breakdown and 2 s re-entry
windows, with a sustained final 1 s bass dip. Low-band rise, full-band
retention and bass-share change must agree. Therefore a five-second analysis
window returns no drop. Alignment uses individual beats only with a usable
grid, never bars or downbeats. All three vocal-position keys remain present
as JSON null; the unvalidated vocal filter and its cut-planning subtraction
have been removed.

The package's 81 library tests include 20 silence state/boundary cases, 15
drop evidence cases, four physical PCM edge cases and three public
drop/vocal fixture cases. They cover the 10 ms isolated click, 60 ms dead-band
dip, threshold inclusivity, complete support windows, every one of the 159
possible partial-bin lengths at 8 kHz, irregular chunking, cancellation and
absolute timing. Real frontend fixtures distinguish equal-total-RMS bass
re-entry from broadband gain recovery; pink noise and vocal-band tones at
amplitudes 0.01/0.1/0.6 retain null vocal keys. These establish the specified
synthetic behavior, not musical drop precision/recall or vocal classification.
Arithmetic stereo-to-mono downmix can still cancel opposite-phase channels;
an RMS-bin duration rule does not assert uninterrupted activity at every PCM
sample.

The 12-case whole-result contract retains its fixtures and schema. Relative
to the pre-task Git version, 24 sound-boundary/derived values change under S1
and 18 vocal values become null under S2; no other fields change. Relative
to the resumed S1 draft, only those 18 vocal values change. API snapshots are
not a substitute for this serialized-semantic check. Detailed before-state,
field-diff audit and validation receipts are retained in the S1/S2 task's
`research/resume-2026-10-07/` directory.

The final Windows correctness matrices passed 888 tests with default features,
854 with Rubato-only, and 836 with all features (SoXR). Each retains the same
two explicitly ignored core tests: a manual descriptor cost sample and the
optional native resampler shim fixture. All six pinned-nightly public API
snapshots ran unchanged. Strict Clippy passed for all three configurations,
warning-denied rustdoc passed for all-features and Rubato-only, and the
declared Rust 1.87 workspace checks passed for all three configurations.
Core's separate minor-policy SemVer checks each reported 196 pass / 58 skip;
they do not validate AutoMix serialized semantics or musical accuracy.
The package accuracy quick runner enforced 135 passing gates, with four
external-corpus metrics explicitly skipped and zero input errors.

The continuation's package performance probe observed Head/Full medians of
37.8146/75.9546 ms before and 22.8251/44.9733 ms after, using seven trials and
two warmups per mode, a byte-identical 12 s stereo 48 kHz fixture, and five-second
windows. Runs were serial and unpinned. The before tree already included S1;
its direct launch left compiler/target/CPU metadata unknown (CPU is also unknown
in the after report). A separate later receipt records the original executable
hash and local toolchain. These are local observations, not a fully matched
speedup claim or an enforced performance gate. Five-second windows also do not
measure the full S2 scan. Raw samples and limitations are retained in the
task's `perf-before.json`, `perf-after.json` and `perf-comparison.json`.

See [the accuracy protocol](../crates/audio-automix/docs/automix-accuracy.md) for the precise confidence
formula, development fixtures, independent metric goldens and required corpus
evaluation. Synthetic precision and absent-corpus skips are not real-music
accuracy evidence. After development on the separate 100-track GTZAN mini
collection, the v9 fallback candidate repeated all 661/685 original evaluation
tracks with zero missing/invalid inputs (2026-09-09). GiantSteps Accuracy1/2
rose from v8's **30.41%/52.34%** to **33.74%/58.85%** and
Ballroom F-measure/AMLt from **70.24%/76.88%** to **72.04%/79.19%**.
Both beat bars pass, but both
tempo bars still fail; the candidate is not accepted for MIR accuracy.
The audited labels are GSNew / `tempo_eval_report` reference 2.0, with 4%
Accuracy1/2; all 661 labels and the frozen v8 scorer outputs match the public
reference. Public baseline audio windows/configurations have not been aligned
to this runner. This repeated evaluation is not fresh unseen validation.
The protocol links all retained aggregate results, source freezes and full
local reports.
Musical-key detection is not implemented or claimed,
so the serialized result has no key status or reserved key payload fields. A
future key contract requires a detector validated against an independently
labeled music corpus rather than pre-freezing an always-empty DTO shape.

### FFT convolution routing

`FFTConvolver` uses direct FIR accumulation for IRs of up to eight taps per
channel, adaptive overlap-save for 2049–4033 taps, regular overlap-save for the
remaining IRs through 4096 taps, and a 1024-frame partitioned tail for longer
IRs. The adaptive route keeps its normal 8192-point plan and adds a 4096-point
plan for callbacks that fit its overlap-save step. The shorter plan is useful
from 2049 taps and up to 4033 taps for the measured 64-frame callback floor.
The short direct kernel keeps a fixed per-channel input history ring and
allocates nothing while processing. It covers one-tap gain filters and short
FIR kernels before they reach the FFT path. The public `strategy()` value
continues to classify direct, regular overlap-save, and adaptive overlap-save
instances as `OverlapSave`, and `fft_size()` reports the equivalent regular
overlap-save size for stable diagnostics.
The benchmark keeps that public strategy label; a focused unit test pins the
private direct/FFT boundary at eight/nine taps.
Both kernels evaluate the same FIR for finite samples, with different
floating-point rounding. Direct FIR limits a non-finite input's effect to
the taps that read it. Overlap-save can propagate a non-finite input through
the entire FFT chunk. The direct multi-tap sum follows IEEE zero-sign rules
with positive-zero history at startup.
Longer IRs use an overlap-save head so room/reverb-length responses avoid one
very large callback FFT. Older tail spectral passes are accumulated through a
deterministic frame-position schedule while the partition fills; the newest
pass and inverse FFT complete the next tail block at the boundary. This keeps
the result independent of callback chunking and leaves only preallocated,
bounded work on the realtime path.

The first short-FIR candidate was measured on a 12th Gen Intel Core i5-12500H
with Rust 1.93.1, Windows MSVC, pinned core 2, full mode and nine trials. At
8192 frames, `process_into` medians for 2/6 channels were 13.71/13.31 ns per
sample for one tap, 12.23/14.84 for two taps, and 13.77/12.08 for four taps in
the original baseline. The direct candidate measured 0.67/0.92, 1.64/1.72, and
2.54/2.52 ns per sample respectively.

A matched follow-up compared the eight-tap candidate with the four-tap
implementation using identical full and heavy matrices. Both include 64-frame
blocks and the adjacent four/five- and eight/nine-tap routes. In the nine-trial
full run at 64 frames, five taps improved from 5.405/5.392 to 3.043/3.048 ns
per sample for 2/6 channels. Eight taps improved from 7.516/7.463 to
3.995/3.987. At 8192 frames, five taps improved by 40.8%/43.3%, and eight taps
by 36.2%/41.1%.

The 15-trial heavy run confirmed the short-block results. At 64 frames, five
taps improved by 44.3%/43.6%, and eight taps by 42.2%/45.8%. At 16384 frames,
five taps improved by 40.7%/46.1%, and eight taps by 37.9%/42.2%. Nine taps
remains on overlap-save. Its full and heavy measurements stayed within 5% of
the four-tap implementation. Direct accumulation at 16 taps was also tested
and rejected because its two-channel full-mode median was 49.9% slower than
overlap-save.

Work validation passed for all 93 cases in both matched runs. The full
comparison passed 52 of 53 throughput rows. The heavy comparison passed 49 of
53. Remaining failures were on unchanged one- and four-tap controls, with
inconsistent timing direction between runs. All five-, eight-, and nine-tap
boundary rows passed in both modes. For the 65536-tap, six-channel, 64-frame
callback, full-mode p99/maximum deadline utilization measured 6.17%/8.86%, and
heavy-mode measured 6.98%/20.18%. Both stayed below the 40% and 50% limits.

The adaptive overlap-save candidate was measured in a pinned 9-trial full run
and a separate 18-trial-per-case callback experiment with forward and reverse
case order. When the 4096-point plan can cover a whole callback, paired callback
p95 medians improved by 33.6/101.5 μs for stereo/six-channel 64-frame blocks
and 32.0/96.6 μs for 512-frame blocks. These savings are 2.52%/7.61% and
0.30%/0.91% of the corresponding 48 kHz callback periods. IRs above 4033 taps
do not allocate the second plan because it cannot cover the measured 64-frame
minimum. The initial dual-workspace build added 229,456 bytes for stereo and
360,688 bytes for six channels over regular overlap-save. The shared-workspace
refinement below reduces that net increase to 163,904 and 295,136 bytes,
respectively. Constructor allocation calls remain about twice the regular
overlap-save count. The earlier 52.9% median setup-time increase was measured
before the workspace refinements and has not been remeasured. Setup work is
outside the audio callback. No repository workload trace establishes how often
real playback uses these IR lengths and callback sizes, so the measurements
describe the convolver path rather than whole-application CPU savings.

The adaptive plans now share the larger plan's processing workspace. A paired
release allocator probe over 2049, 3585, and 4033 taps measured 65,552 fewer
live bytes per adaptive convolver. Reusing the IR-transform staging arrays for
processing also reduced construction peak by 32,768 bytes in the adaptive range
and 65,536 bytes for regular 8192-point overlap-save. Constructor allocation
calls fell by two for adaptive instances and one for regular overlap-save. The
callback timing trials did not show a consistent direction, so the demonstrated
benefit is memory reduction rather than a claimed speedup.

A follow-up pass targeting medium/long IRs, spectrum analysis, and callback DSP
without altering audio quality measured the following improvements against
clean `8e92742` on `12th Gen Intel(R) Core(TM) i5-12500H` (Windows MSVC,
rustc 1.93.1, pinned to P-core 2 with High priority):

- **Partitioned convolver plan/workspace sharing and AVX2+FMA spectral
  kernels**: `PartitionedConvolver` shares FFT plans and `OverlapSaveWorkspace`
  with its head engine and reuses setup scratch across tail partitions;
  `audio_lifecycle_memory_perf --quick` (8,192 stereo taps) measured setup
  allocations falling from `74` to `40`, setup peak from `788,384` to
  `689,920` bytes (`-98,464` B), retained Rust heap from `772,096` to
  `689,920` bytes (`-82,176` B), and setup median from `676.9` to `509.8` μs.
  With runtime-detected AVX2+FMA `_mm256_fmaddsub_pd` spectral kernels,
  interleaved ABBA `audio_convolver_perf --quick --pinned` runs improved
  steady-state throughput by `-25.2%` to `-44.2%` across `8,192`–`65,536` taps
  and `-8.8%` to `-14.7%` at `2,047`/`4,096` taps (`ir_frames=2047`
  `14.04/14.92 -> 11.97/12.80` ns/sample; `ir_frames=32768`
  `78.09/121.42 -> 58.54/67.81` ns/sample; `ir_frames=65536`
  `99.68/152.80 -> 68.42/110.17` ns/sample for 2/6 channels).
- **Multi-resolution `SpectrumAnalyzer` window/scratch sharing and precomputed
  tilt**: Sharing one `Arc<[f64]>` window, one `window_power_mean`, and one
  analyzer-owned FFT input/spectrum/scratch and magnitude buffer set across
  tiers reduced 48 kHz / 128-bin setup live Rust heap from `595,680` to
  `365,992` bytes (`-229,688` B, `-38.6%`; peak `596,008 -> 366,320` B;
  allocations `178 -> 171`) with bit-identical output, and improved
  `audio_component_perf --quick --pinned` multi-resolution `push` from
  `29.14` to `23.89` ns/input-sample (`-18.0%`).
- **Bit-exact oversampled `Saturation` zero-residual skip and `PeakLimiter`
  branch-wrap indexing**: Tracking drained FIR history allows sub-threshold
  oversampled frames to skip redundant waveshaper and FIR work bit-identically.
  Paired `audio_callback_chain_perf` full runs (9 trials × 7,500 iterations,
  P-core 2) improved `active_dsp_no_convolver` by `-22.0%` to `-35.6%`
  (`95.77 -> 74.75` ns/sample at 512 frames), `active_dsp_with_convolver` by
  `-13.5%` to `-26.2%` (`115.19 -> 87.10` ns/sample at 512 frames), and
  `isolated_saturation_4x` by `-9.1%` to `-31.6%`, passing all 8 acceptance
  gates.

| Report | Data |
| --- | --- |
| Adaptive shared-workspace memory comparison | [`convolver-adaptive-shared-workspace-memory-2026-11-27.csv`](data/convolver-adaptive-shared-workspace-memory-2026-11-27.csv) |

The refined candidate's public full report contains 93 cases and 53 baseline
comparisons, with 51 passing. The two over-5% comparisons are unchanged
one-tap/64-frame controls at +6.57% and +7.39%, each about 0.05 ns/sample in
absolute terms. Targeted adaptive callback measurements and the long-IR
65536-tap controls passed. The short one-tap control timing has varied across
earlier runs.

| Report | Data |
| --- | --- |
| Full baseline | [`convolver-short-fir-full-baseline-2026-11-26.json`](data/convolver-short-fir-full-baseline-2026-11-26.json) |
| Full candidate | [`convolver-short-fir-full-candidate-2026-11-26.json`](data/convolver-short-fir-full-candidate-2026-11-26.json) |
| Eight-tap boundary baseline | [`direct-8-boundary-64-full-baseline-2026-11-26.json`](data/direct-8-boundary-64-full-baseline-2026-11-26.json) |
| Eight-tap boundary candidate | [`direct-8-boundary-64-full-candidate-2026-11-26.json`](data/direct-8-boundary-64-full-candidate-2026-11-26.json) |
| FIR EQ baseline | [`fir-eq-short-fir-clean-baseline-2026-11-26.json`](data/fir-eq-short-fir-clean-baseline-2026-11-26.json) |
| FIR EQ candidate | [`fir-eq-short-fir-candidate-2026-11-26.json`](data/fir-eq-short-fir-candidate-2026-11-26.json) |
| Adaptive overlap-save full baseline | [`convolver-adaptive-overlap-save-full-baseline-2026-11-27.json`](data/convolver-adaptive-overlap-save-full-baseline-2026-11-27.json) |
| Adaptive overlap-save full candidate | [`convolver-adaptive-overlap-save-full-candidate-2026-11-27.json`](data/convolver-adaptive-overlap-save-full-candidate-2026-11-27.json) |
| Adaptive overlap-save callback summary | [`convolver-adaptive-overlap-save-callback-summary-2026-11-27.csv`](data/convolver-adaptive-overlap-save-callback-summary-2026-11-27.csv) |

The routing and partition size remain exposed as
`PARTITIONED_CONVOLUTION_IR_THRESHOLD` and
`PARTITIONED_CONVOLUTION_PARTITION_SIZE`; use `audio_convolver_perf` and
`audio_fir_eq_perf` before changing either value.

For stereo IRs of at least 65536 taps, the first 8192 taps retain this base
engine and later taps use a scheduled 4096-frame tier. The late IR offset pays
for capture and computation without adding external latency. FFT work is
spread across frames and kept away from base-tier boundaries. Other channel
counts and shorter IRs retain uniform partitions. The measured CPU gain costs
about 766 KiB of extra stereo heap, and the 64-frame p99 rises slightly;
see [the nonuniform convolution results](convolver-performance.md) for the
complete quality, CPU, callback and memory evidence, including rejected cases.

### FIR EQ IR generation

`FirEq` designs a linear- or minimum-phase impulse response from 10 band gains;
the IR is then convolved (typically with `FFTConvolver`) to apply the EQ.
Generation is an offline/control-thread cost, not a per-sample one. On this
machine a 511-tap linear-phase design has a seven-trial quick median of ~37 μs;
minimum-phase is ~114 μs because of the extra cepstral phase shaping, and cost
scales with tap count (`audio_fir_eq_perf`). The generated response preserves
absolute band gain: a uniform +6 dB curve remains +6 dB. A one-tap design is
explicitly a pure scalar at the 1 kHz reference (flat 0 dB is `[1.0]`).

### Resampler routing & geometry contracts

Exact 2x `Linear + High` upsampling uses a dedicated 127-tap symmetric
half-band FIR. Other common ratios use this crate's owned FFT stream with the
former Rubato 4.0 filter arithmetic and quality-specific FFT geometry.
UltraHigh retains its longer FIR. Large reduced ratios use an owned,
output-driven sinc stream with bounded history. Linear routes remove leading
delay and emit the exact rounded input duration. The existing `rubato` feature
selects this backend, whose runtime name is `rust`; it does not enable the
upstream Rubato package. That package is optional under the benchmark-only
`raw-rubato` feature. See [replacement evidence](resampler/replacement.md).

For `PhaseResponse::Minimum` and `Maximum`, the pure-Rust backend instead
builds an exact spectral (FFT block-convolution) rational resampler during
setup from the same low-pass magnitude target: real-cepstrum spectral
factorization produces the causal minimum-phase kernel, its reversal produces
the maximum-phase kernel, and the kernel's complex spectrum is applied through
an overlap-save input FFT, an exact decimation alias fold, and an inverse
output FFT. The fold keeps all `down` alias terms per bin, so the engine
matches the previous time-domain polyphase convolution to < 1e-9
(regression-tested across ratios, tiers, and both phases). The engine accepts
only reduced rate components up to 1024; unsupported geometry returns a typed
initialization error instead of silently using linear phase. Its reported
algorithmic latency and finite tail preserve the actual causal response.
Tests cover phase-energy ordering, magnitude preservation, 20 kHz gain,
THD+N, alias rejection, arbitrary chunking, reset, drain, and no allocation
after setup. Both backends share the streaming cursor and terminal-reset
contract.

---

## Regression & Baselines

### Baseline compatibility

Baseline comparison rejects mismatched schema, probe, Rust target/compiler,
OS/architecture, CPU, Cargo profile, feature set, mode, conditions, or case
set; an unavailable required environment field is also rejected. Revision and
dirty state are recorded but may differ. Aggregate reports retain every trial
plus min/median/nearest-rank p95/max; the tail report retains every callback
and extends the distribution through p99.9. All include the complete build
environment. Benchmark reports record the compiled backend in the environment
`features` field (`resampler-soxr` / `resampler-rust`) and in the
`algorithm` labels, so performance baselines recorded before backend labeling
are incompatible with new reports.

### Regression thresholds

The default gate allows exactly **10% median** regression and fails above it.
The active callback-chain defaults allow **10% median, 20% p99, and 30% p99.9**
regression. The three coverage probes also accept `--baseline` and the shared
10% median limit. Their case keys and conditions include fixture identity,
feature set, workload geometry, and backend, so a PCM fixture cannot be
compared with a different codec corpus and a SoXR lifecycle report cannot be
compared with a Rubato report.

### Pinned measurements

On Windows, the convolver's opt-in `--pinned` mode records the logical core in
report conditions and additionally enforces the machine-local 65536-tap,
6-channel, 64-frame p99/max callback gates. Pinned and unpinned reports are
baseline-incompatible.

---

## Reproducibility

### Workloads

Omit `--quick` for the full workload, or pass `--heavy` to performance probes
that advertise it. The quality bench uses quick/full only. Quick mode is the
routine shared-CI workload; full and heavy modes exist for deeper
machine-local evidence.

### JSON reports

The standardized evidence entry points write versioned JSON reports:

```bash
cargo bench --bench audio_quality_measurements -- --quick --enforce --out target/bench-reports/quality.json
cargo bench --bench audio_callback_chain_perf -- --quick --enforce --out target/bench-reports/callback.json
cargo bench --bench audio_callback_tail_perf -- --quick --enforce --out target/bench-reports/callback-tail.json
cargo bench --bench audio_output_render_perf -- --quick --enforce --out target/bench-reports/render.json
cargo bench --bench audio_resampler_streaming_perf -- --quick --enforce --out target/bench-reports/resampler.json
cargo bench --bench audio_resampler_matrix_perf -- --quick --enforce --out target/bench-reports/resampler-matrix.json
cargo bench --bench audio_convolver_perf -- --quick --enforce --out target/bench-reports/convolver.json
cargo bench --bench audio_convolver_perf -- --quick --enforce --pinned --out target/bench-reports/convolver-pinned.json
cargo bench --bench audio_fir_eq_perf -- --quick --enforce --out target/bench-reports/fir-eq.json
cargo bench --bench audio_gapless_comparison_perf -- --quick --enforce --out target/bench-reports/gapless.json
cargo bench --bench audio_decoder_perf -- --quick --enforce --out target/bench-reports/decoder.json
cargo bench --bench audio_component_perf -- --quick --enforce --out target/bench-reports/components.json
cargo bench --bench audio_lifecycle_memory_perf -- --quick --enforce --out target/bench-reports/lifecycle-memory.json
```

Baseline comparison example (callback tail, Windows pinned):

```bash
cargo bench --bench audio_callback_tail_perf -- --quick --enforce --pinned --pin-core 2 \
  --out target/bench-reports/callback-tail-baseline.json
cargo bench --bench audio_callback_tail_perf -- --quick --enforce --pinned --pin-core 2 \
  --baseline target/bench-reports/callback-tail-baseline.json \
  --out target/bench-reports/callback-tail-candidate.json
```

---

## CI Enforcement

GitHub's default-feature shared runner generates and uploads nine quick JSON
artifacts; the pure-Rust job additionally runs decoder, component, and
lifecycle-memory quick reports with `--no-default-features --features rubato`.
The fixture-driven gapless comparator remains outside CI. Unpinned
callback-tail runs act as report-integrity gates on shared CI. Neither job
imposes a cross-machine absolute nanosecond threshold.

---

## Scope & Limitations

This document does **not** measure:

- DAC latency
- driver latency
- CPAL/WASAPI buffer negotiation and device callback scheduling
- end-to-end play-button-to-sound latency
- network streaming latency
- cold filesystem performance
- subjective listening quality
- cross-machine absolute performance

None of these probes owns or opens an audio device. CPAL/WASAPI buffer
negotiation, device callback scheduling, driver latency, DAC latency, and
user-visible play-button-to-sound latency require a consuming-application
integration benchmark and remain outside this crate's evidence boundary.

Additional limits already stated inline: all timing is same-machine evidence
(likely to differ by CPU, compiler version, and load); scheduler noise remains
in raw distributions even under affinity/priority pinning; native allocator
accounting excludes allocations made outside Rust's global allocator;
single-machine results are not universal hardware guarantees; parameter-step
continuity is bounded per sample at one sample rate and block size, which is not
the same as an inaudible transition.

---

## Detailed Measurements

The sections above carry the summary tables and all gate contracts. This
section retains the deeper per-run evidence: resampler Pareto updates, routing
comparisons, and offline-render measurements.

### Resampler performance & Pareto updates

#### 2026-10-10 inplace FFT spectrum and bounded retention

The owned FFT now reuses the forward spectrum for inverse preparation, reading
each conjugate pair before overwriting it. Retained Rust heap falls another
**5.9–9.5%**, to 88.16 / 88.17 / 143.03 / 72.01 / 146.53 KiB for the four
stereo directions and six-channel 44.1→48. Filter coefficients, geometry,
arithmetic and scheduling are unchanged. The two existing FFT oracles cover
556,212 outputs with maximum error 0; the allocation-free streaming test passes.
The earlier full quality grids were not rerun for this storage-only change.

The single 80-trial paired schedule does **not confirm another speedup**:
baseline timing drift exceeds the apparent largest gain, and six-channel
44.1→48 has a 2.9% higher observed median. All raw results remain visible;
no extra timing retries were made. The memory benefit is established separately.

The new optional retention mode measured **12 recipes in 14 children, 896
complete streams**, with 32 reuse/reset and 32 recreate/drop cycles each.
Heap busy-byte snapshots stay flat within each sequence and recreate/drop
returns to the warmed baseline. r8brain's 1431.42 KiB process retention after
initial pool warmup does not accumulate further in these cycles. This does
not identify the retained blocks or prove long-term leak freedom.

Project SoXR and raw libsoxr now have both capacity observations: respectively
195.05 and 195.03 KiB/instance at common and advertised caller capacities.
Exact native allocation calls/peaks and long-duration growth remain open.
See the [current comparison](resampler/comparison.md#spectrum-storage-sharing-and-lifecycle-retention),
[paired data](data/resampler-spectrum-reuse-2026-10-10.json), and
[lifecycle data](data/resampler-retention-2026-10-10.json).

#### 2026-10-10 shared FFT storage and supplemental diagnostics

The latest owned FFT shares forward-input/inverse-output storage and scratch,
and specializes interleaved transfers for mono/stereo/6-channel layouts.
Retained Rust heap falls **5.6–8.7%**. One final paired schedule (80 valid trials)
measures **0.3% / 5.5% / 4.7% / 3.1% / 2.6%** wall-time reductions for stereo
44.1→48 / 48→44.1 / 44.1→96 / 96→44.1 and six-channel 44.1→48, respectively.
The first is effectively unchanged; these are machine-specific observations.
The full-block RealFFT oracle compares 404,400 outputs with maximum error 0,
including generic/specialized layouts, overlap and reset. The same filter is
retained; future algorithms still may depart from Rubato samplewise identity.

New standalone diagnostics add four-level tone response/residuals, two local
group-delay estimates, centered-impulse ringing/settling, dense finite
transition/stopband points, silence and 64/128/512-frame call tails. **447
complete finite renders per owned arm have identical quality metrics**;
192 FFmpeg control renders are also retained. Group delay describes the
compensated output timeline, not device/API buffering. Zero-nanosecond buffered
calls remain visible as below timer resolution. The final owned passes had no
source-buffer deadline exceedances among 30,720 calls.

Twenty memory-only runs compare common/adapter-advertised caller capacity for
ten recipes. FFmpeg process heap increment falls **2241.22→705.22 KiB/instance**
when caller capacity changes from 33,326 to 8,749 frames; neither is a claim of
minimum native memory. Lazy native progress-label formatting removes successful
wrapper allocations; all ten recipes report zero Rust-side hot allocation
operations, without counting C/C++ malloc/free.

The [main comparison](resampler/comparison.md#time-buffer-sharing-and-supplemental-metrics)
contains the updated tables, limits and metric-gap inventory. Raw evidence:
[paired resources](data/resampler-fft-layout-2026-10-10.json),
[diagnostics](data/resampler-diagnostics-2026-10-10.json), and
[capacity memory](data/resampler-capacity-memory-2026-10-10.json).
Exact native allocation peaks, subnormal behavior, full parameter/platform
coverage, multistream pressure and device latency remain open. Matching
FFmpeg default speed at the owned response remains unproven.

#### 2026-10-10 fused FFT and CPU/memory results

The owned Rust backend now fuses filter multiplication with inverse-real-FFT
preparation, retaining coefficients, FFT sizes, frequency mapping, normalization
and stream scheduling. On the Intel Core i5-12500H Windows host, paired
512-frame measurements reduced wall time by **11.8% / 13.5% / 3.2% / 5.1%**
for stereo 44.1→48 / 48→44.1 / 44.1→96 / 96→44.1 kHz, and **5.4%** for
six-channel 44.1→48 kHz. These gains use a paired before/after schedule, not the
older v7 timing baseline.

An independent RealFFT comparison covered 15 geometries and 151,812 scalar
outputs with maximum absolute error 0; the existing resampler suite passed
59 tests. The quality grids below were not rerendered for this fusion.
**Future algorithms may differ sample by sample from Rubato, but objective
quality must not regress.**

The new resource report covers **57 configurations and 248 steady trials**.
Selected stereo 44.1→48 kHz results:

| Recipe | ns/input sample | One-core CPU budget | Rust retained / peak KiB | Private-commit increment KiB/instance |
| --- | ---: | ---: | ---: | ---: |
| Owned Rust | 6.615 | 0.0584% | 106.62 / 106.62 | 117.81 |
| Raw Rubato, FFT 1024/2 | 7.079 | 0.0623% | 250.96 / 250.96 | 280.12 |
| Project SoXR, High/Linear | 6.892 | 0.0614% | 0.02 / 0.02 (Rust only) | 284.75 |
| Raw libsoxr, HQ/Bits20 | 7.045 | 0.0619% | not captured (native) | 284.75 |
| FFmpeg SWR, default filter | 4.640 | 0.0405% | not captured (native) | 2245.38 |

CPU budget means the fraction of one logical CPU needed for real-time audio.
Memory increments average 32 simultaneously live, warmed instances and are
page-granular process measurements. The caller output capacity is
`ceil(512 * output_rate / input_rate) + 32,768` frames; native workspaces may
scale with it. These values do not rank minimum possible native memory usage.
The report also records thread user/kernel time, cycles, working set, peak
working set, private commit, page faults and lifecycle allocation counts.

Owned Rust has zero measured process/finish/reset heap operations. The seven
native-shim adapters had temporary Rust-side allocations in that earlier run, and Rust counters
do not capture C/C++ allocations. Exact native heap/peak payload, hours-long
memory trends, other CPUs/platforms, the full parameter/amplitude matrix and
device latency remain uncovered. One of four longer FFmpeg 48→44.1 resource
trials failed the exact-duration drain check; its steady CPU data is retained,
but it is not a successful complete-stream check.

Fusion closes part of the CPU gap without shortening the filter. FFmpeg uses
short SIMD polyphase filters at its selected defaults, with a different
bandwidth/rejection tradeoff; matching that speed at the owned response remains
unproven. The main [resampler comparison](resampler/comparison.md) contains the
paired improvements, full engine table, quality results and FFmpeg analysis.
See the [resource report](resampler/resources.md) and
[raw data](data/resampler-resources-2026-10-10.json) for all resource measurements.

Native-inclusive heap snapshots have since been added for 11 recipes at stereo
44.1→48 kHz. Warmed Windows heap increments include FFmpeg 2241.22 KiB/instance,
libsamplerate 859.58 and project SoXR 195.05. These process heap block counts
complement private commit and working set; they are not exact native allocator
request sizes, allocation-call counts or temporal peaks. The new
`--resource-memory-only` mode collected these without rerunning throughput or
quality grids. The main comparison now includes the
[native heap table](resampler/comparison.md#native-inclusive-heap-snapshots-2026-10-10)
and a prioritized [metric-gap inventory](resampler/comparison.md#coverage-verdict).

#### Historical 2026-10-10 pre-fusion comparison repair

The v7 comparison corrects trial-to-engine attribution and replaces the old
two-tone quality summary with explicit response/alias/image/channel grids.
Two sequential feature builds contain 100 rate/channel/engine cases, 1,500
identified throughput trials and 400,000 individually timed process calls.
All measured v7 cases pass complete input/output/drain and finite-probe checks;
the independent raw-record reconstruction passes 30,803 checks. Cross-engine
quality and speed remain report-only.

Before fusion, at stereo High/Linear and 512 input frames, owned Rust measured
7.559 / 7.029 ns/input-sample for 44.1→48 / 48→44.1 kHz. The selected FFmpeg defaults measured
4.521 / 4.401 in the same run, but the 23 kHz reverse-alias probe was −19.93 dB
for FFmpeg versus −185.34 dB for owned Rust. This is a quality/cost difference,
not equal-quality performance acceptance. The owned and raw Rubato quality
grids match exactly in the five measured cases.

Per-call percentiles come from a separate instrumented pass. Input consumed
through the first producing call is distinct from compensated API latency.
The reset/render repetition phase compares complete sample vectors, including
warmup and every drain chunk; its working-set observations are report-only and
do not establish long-duration leak freedom. Full tables, identities, numerical
limits and commands are in [resampler/comparison.md](resampler/comparison.md).

#### Historical 2026-07-27 adapter work

Stereo SoXR v2 replaces two native mono states plus deinterleave/reinterleave
scratch with one native interleaved state. Against the former project route,
steady/setup/reset/drain improved by 56.16/44.45/47.73/58.28% for 44.1-to-48
kHz and 39.42/33.68/44.30/49.69% for 48-to-44.1 kHz. Five pinned 15-trial
heavy reports compare v2 with raw stereo libsoxr under the same f64 HQ/Bits20
recipe. The median of the five per-run deltas is +1.73% forward and −1.94%
reverse, so both directions are classified as statistically tied rather than a
universal win. The reports retain one +11.11% reverse steady outlier, one
+4.27% forward outlier, and one +6.40% reverse drain outlier; none repeated in
the adjacent confirmations. Median-of-run setup/reset/drain deltas remain
between −3.48% and +0.70%.

The final complete 11-engine confirmation measured SoXR v2 / raw libsoxr at
8.569 / 8.632 ns/input-sample forward and 7.424 / 7.368 reverse. Those deltas
are −0.73% and +0.75%, preserving the tied conclusion. All 22 cases were valid,
the 11 coverage rows were terminal, and `run_failures` was empty.

Rubato v17 retains 1024/2 High geometry while removing adapter work through
bulk channel copies, split FIFO/caller input, partial-zero FFT drain, and direct
terminal truncation. In the final-source public heavy confirmation, all 16
canonical rate/API/caller medians improved 12.35% to 36.83% against the matched
v12 A2 report; the least favorable p95 delta was +2.67%. A same-run strict
1024/2 control measured project/raw medians of 8.182/8.592 ns/input sample
forward and 7.025/6.908 reverse. The project is 4.77% faster forward and 1.70%
slower reverse; by the 2% decision rule that is a forward win and reverse tie.
Project/raw p95 is 13.696/14.226 forward and 8.336/8.599 reverse, about 3% to
4% lower for the project in both directions. The first final-source public
heavy run is also retained: system-wide frequency variation on the Balanced
Windows plan made several rows fail the v12 threshold before the immediate
confirmation passed. Raw trials and all reports remain under the Pareto task's
`research/` directory.

The July quality results use their original probe. For updated multi-engine
throughput, lifecycle, latency and repaired objective-response measurements,
see [resampler/comparison.md](resampler/comparison.md). The selected recipes
have different quality/cost targets; their speed ordering does not establish
equal-quality performance.

#### Half-band and FFT routing comparisons

Against a same-revision retained-FFT baseline, the 48-to-96 half-band route
reduced 128/256/512-frame `process_checked` medians from
36.104/14.354/17.667 to 5.849/5.807/6.026 ns/input sample (83.8%, 59.5%, and
65.9%). All cases passed consumed/produced and finite-output work validation.

In the 2026-07-25 same-machine paired quick matrix
(`audio_resampler_matrix_perf`, rubato backend, 512-frame stereo
`process_checked`), routing UltraHigh Linear onto the one-sub-chunk FFT
engine cut 44.1-to-48 kHz from 101.13 to 8.15 ns/input sample (~12.4x) and
48-to-96 kHz from 163.87 to 10.22 (~16x), with median setup falling from
5.82/6.26 ms to 0.16/0.20 ms; no other case regressed beyond run noise. In the
same matrix, the 48-to-96 kHz High/Minimum spectral route fell from 1098.5 to
15.5 ns/input sample (~71x) and 44.1-to-48 kHz High/Minimum from 604.0 to
191.4 ns/input sample (~3.2x); no Linear-path case regressed beyond run noise.

### Offline render evidence

`OutputRenderChain` deliberately requests UltraHigh; since the 2026-07-25
routing change, pure-Rust resampled offline rendering uses the one-sub-chunk
FFT route instead of sinc. In the 2026-07-25 quick probe, the active
44.1-to-48 kHz 4096-frame render measured 103.02 ns/input sample for a
one-second input and 82.92 for five seconds (0.91% and 0.73% realtime
factors), compared with 353.97 and 266.38 (3.12% and 2.35%) for the retired
UltraHigh sinc route in the 2026-07-22 quick probe.

---

## Exploratory Measurements

These measurements are useful for optimization guidance but are **not
release-quality evidence**: they carry no JSON artifact, no environment
identity, and no baseline contract, and they are not run in CI.

### Lock-free parameter reads (`audio_lockfree_params_perf`)

Reading the full set of cached parameters once per callback costs about
**7 ns** with the generation-based snapshot path, versus ~50 ns for a naive
split-atomic field-by-field read and ~83 ns for an unconditional `ArcSwap`
guard load — an ~86% to ~92% improvement.

The `ArcSwap` figure is a historical comparison against the crate that used to
back the control-side snapshot store. As of 2026-08-13 `arc-swap` is no longer a
dependency: the control side holds `Mutex<Arc<T>>`, which is never touched by the
audio callback, and the realtime path is unchanged.

`audio_lockfree_params_perf` is a machine-local exploratory probe, not a
report-backed evidence gate. It emits no JSON artifact and carries no
environment, case-key, or baseline identity, and it is not run in CI. Its
`--enforce` mode asserts a fixed 3% same-run improvement of the lock-free path
over its mutex reference from a single wall-clock sample, so a red result
there is a hint to re-measure rather than a traceable regression.

### Sub-microsecond callback tails

Sub-microsecond bypass tails remain report-only because a 100 ns timer tick
can look like a 50% relative change; their raw samples and missed deadlines
are not trimmed or hidden.

### Equal-rate lifecycle rows

Equal-rate resampler setup/finish (112.0/4.1 μs on the final SoXR quick run)
and timer-quantized Convolver ownership operations remain report-only; only
the seven stable timing cases gate against a baseline.
