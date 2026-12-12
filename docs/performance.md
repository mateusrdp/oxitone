# Performance

All figures come from the development container: x86_64, 2 vCPUs (AVX2 + FMA, shared cloud host), Rust 1.97, release profile with LTO. Expect noise of ±15% between runs on this host. Re-measure on real desktop hardware before drawing fine-grained conclusions.

How to reproduce:

```sh
cargo bench -p oxitone-dsp --bench dsp
cargo test --release -p oxitone-dsp --test quantum_timing -- --nocapture
```

## Per-quantum processing time (full chain)

32 graphic bands, plus 32 parametric bells with a preamp, every band active and different per channel. Quantum is 1024 frames at 48 kHz, which gives a budget of 21 333 µs. The figures are the mean over 2000 quanta, after interleaving stages four at a time (see decisions D7).

| Channels | Mean | Best | Share of budget |
|---:|---:|---:|---:|
| 2 | 156 µs | 118 µs | 0.73 % |
| 6 | 304 µs | 241 µs | 1.43 % |
| 8 | 261 µs | 243 µs | 1.22 % |
| 32 | 1079 µs | 1000 µs | 5.06 % |

Before interleaving, the same test measured 284 / 572 / 615 / 2318 µs.

## Bank throughput by precision and lane width

Criterion, 1024-frame quantum, bells at 48 kHz. Throughput counts samples (frames × channels) per second.

| Variant | 2 ch, 8 bands | 2 ch, 64 bands | 8 ch, 64 bands | 32 ch, 64 bands |
|---|---:|---:|---:|---:|
| f32 × 8 lanes | 77 M/s | 11.5 M/s | 41.9 M/s | 38.0 M/s |
| **f64 × 4 lanes** (chosen) | **112 M/s** | **17.3 M/s** | **34.2 M/s** | **32.2 M/s** |
| f64 × 8 lanes | 50 M/s | 7.0 M/s | 24.5 M/s | 21.9 M/s |

At 32 channels, f64 costs about 15% against f32. At stereo it is faster, because f32 × 8 spends six of its eight lanes on padding. f64 × 8 runs out of vector registers once four stages are interleaved.

## Control side

| Operation | Time |
|---|---:|
| Graphic EQ solve plus coefficients (32 bands, all non-zero) | ≈ 80 µs |
| Build a chain with a profile (designers, coefficients, banks), 2–8 ch | 0.2–0.6 ms |
| Apply a profile, linked (one group per plugin) | 50–70 µs |
| Apply a profile, 2 ch individual | 135 µs |
| Apply a profile, 6–8 ch individual | 390–420 µs |

The profile figures come from `cargo test --release -p oxitone-core --test chain -- --ignored --nocapture`. Each figure switches between two profiles in which every group has different graphic EQ settings, so every group is solved. The cost scales with the number of distinct groups, not channels, and stays on the PipeWire thread (decisions D30). Audio-thread cost is unchanged from the tables above: groups only change which coefficients each lane carries.

The first version of the graphic EQ solve took 400 µs. Two changes brought it down: precomputing `sin²(πf/fs)` per fit frequency, and taking one logarithm per point over the product of the band magnitudes instead of one per band.

## Allocation

`tests/no_alloc.rs` runs `process`, a transition, a full crossfade and retirement under a counting global allocator and asserts zero allocations.
