# Decisions

Each entry records the decision, the alternatives considered and the reason.

## D1: native Rust biquads, not LSP LV2 equalizers
- **Decision:** write the equalizer DSP natively in Rust (`oxitone-dsp`).
- **Alternatives:** host the LSP equalizer LV2 plugins that EasyEffects uses.
- **Reason:** LSP's equalizers exist only in mono, stereo, LR and MS variants and cap at 32 bands. OxiTone needs arbitrary channel counts, per-group settings and an unlimited number of parametric bands. A biquad cascade is small, well understood and easy to make SIMD-parallel across channels. The plugin interface still allows LV2-backed plugins later.

## D2: development environment differs from the target
- **Decision:** develop and verify in the available container (Ubuntu 24.04, PipeWire 1.0.5, Rust 1.97 from rustup), coding only against PipeWire APIs present since 1.0. CI runs on `debian:sid`.
- **Alternatives:** none in this session; there was no Debian sid host and no network access to static.rust-lang.org, so `rustup update` could not run here.
- **Reason:** Debian sid ships a newer PipeWire. Code written against the 1.0 API runs on it unchanged, and CI checks the build on sid.

## D3: transposed direct form II with f64 coefficients and state
- **Decision:** TDF-II sections with f64 coefficients and state. Audio stays f32 at the boundaries.
- **Alternatives:** f32 TDF-II; direct form I; f64 × 8 lanes.
- **Reason:** TDF-II needs two state variables per section and has good numerical behaviour in floating point. f64 removes the coefficient-quantisation and noise problems of low-frequency, high-Q sections, where the poles sit close to z = 1 (`low_frequency_high_q_stays_accurate` checks 20 Hz at Q 10 to 0.05 dB). Benchmarks (`docs/performance.md`) show f64 × 4 is faster than f32 × 8 at stereo and about 15% slower at 32 channels, a negligible cost.

## D4: SIMD across channels with runtime dispatch
- **Decision:** process channels in lane blocks (4 × f64). Code is written as fixed-size array loops, which LLVM vectorises, inside `multiversion` functions (AVX2+FMA, AVX, SSE4.1, NEON, with a scalar fallback).
- **Alternatives:** `std::simd` (nightly only); the `wide` crate (selects instructions at compile time, so it cannot dispatch at runtime); hand-written intrinsics; `target-cpu=native`.
- **Reason:** portable binaries with no unsafe SIMD code, and the same source serves every target.

## D5: stage-major processing over transposed chunks
- **Decision:** transpose 64-frame chunks of each lane block into an interleaved scratch buffer on the stack, run the stages over the chunk, then transpose back.
- **Alternatives:** sample-major (all stages per frame, gathering from channel slices each time).
- **Reason:** coefficients and state stay in registers for a whole chunk, and two scratch buffers (2 × 2 KiB) stay in L1.

## D6: crossfade on coefficient changes
- **Decision:** a new coefficient set crossfades linearly over 10 ms against the old one. Filter state carries over when a lane block's stage layout is unchanged. While a crossfade runs, the next update waits.
- **Alternatives:** per-sample coefficient interpolation.
- **Reason:** interpolating TDF-II coefficients is not guaranteed stable for large jumps (bands appearing or disappearing, type changes), and band activation changes the stage count, which interpolation cannot express. The crossfade doubles the cost only during the 10 ms fade. The unit test bounds the sample-to-sample step during a +24 dB jump. **Open:** a listening test on real hardware is still pending.

## D7: interleave four stages per frame loop
- **Decision:** `run_stages` runs stages in groups of four inside one frame loop.
- **Alternatives:** one loop per stage.
- **Reason:** each stage's recurrence is a chain of dependent FMAs, so it is bound by latency. Four independent recurrences per loop let the CPU overlap them: the full chain ran 1.8 to 2.2× faster in the per-quantum test.

## D8: graphic EQ band-interaction compensation
- **Decision:** use the interaction-matrix method (Välimäki & Liski 2017) with a 17 dB prototype gain and a weighted least-squares fit at the band centres (weight 1) and midpoints (weight 0.1). A small ridge term (1e-3) is added, then up to 6 fixed-Jacobian refinement steps on the true response. Band filters are bells with a digital bandwidth of 0.44 octaves (cookbook bandwidth form, which compensates bilinear cramping near Nyquist). Bands above 0.465·fs are dropped.
- **Alternatives:** a plain square solve at the centres; a fixed Q (4.32 or 2.5); a wider bandwidth.
- **Reason:** measured by `sweep_parameters`. At 0.44 octaves, random sliders in ±12 dB land within 0.01 dB of their targets at every centre, and smooth curves ripple at most 0.9 dB between centres. At 1/3 octave the ripple was 2.1 dB, and at 0.5 octave jagged settings missed by 2.1 dB at the centres. A fixed Q gave up to 9 dB of error above 10 kHz from cramping. Solving takes about 80 µs on the control side.

## D9: preamp folded into the first stage
- **Decision:** fold each plugin's preamp into the first active stage's numerator, or use a single gain stage if no band is active. Identity stages (0 dB bells and shelves) are never sent to the audio thread, and a bank with no stages is skipped entirely.
- **Reason:** unity and preamp gain then cost nothing at runtime.

## D10: parametric solo semantics
- **Decision:** solo applies among enabled bands. If any enabled band is soloed, only the enabled soloed bands are audible.
- **Reason:** this matches common EQ behaviour, and a disabled band never becomes audible by surprise.
