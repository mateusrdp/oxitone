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

The output chain ends in a gain stage that cancels the device's volume (D64). On 8 channels and 1024 frames (release build, mean of 20 000 blocks) it takes about 3.5 µs at a gain other than 1.0, 0.02 µs at exactly 1.0, and about 6 µs for the one block in which the gain changes (the figure includes refilling the test buffer). Next to the chain above that is below 0.1 % of the quantum.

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

`tests/no_alloc.rs` runs `process`, a transition, a full crossfade and retirement under a counting global allocator and asserts zero allocations. `oxitone-core/tests/no_alloc.rs` does the same for a reorder: adopting the new chain, running both chains through the warm-up and crossfade, and retiring the old one.

## Reordering plugins

A new plugin order costs one chain build on the control side (0.2–0.6 ms, above). On the audio thread both chains run for 110 ms (100 ms warm-up, 10 ms crossfade), so the chain's cost roughly doubles for that time, plus copying the input to scratch buffers. The scratch buffers, channels × 8192 samples of `f32` (64 KiB at stereo, 256 KiB at 8 channels), are allocated with the new chain on the control side and freed with the old one, so nothing stays allocated between reorders (D76).

## UI

### Curve redraw

`cargo test --release -p oxitone-app curve_redraw -- --ignored --nocapture`. The view is 1920 × 400 px at scale 1. The graphic EQ has 32 jagged bands in ±12 dB, and the parametric EQ 10 bells plus a preamp. Each figure is the mean of 300 redraws.

| Step | Time |
|---|---:|
| Evaluate the parametric curve (10 bands, 1920 points) | 30 µs |
| Evaluate the graphic curve (solve + 32 bands) | 128 µs |
| Draw with tiny-skia (curve, fill, combined curve) | 707 µs |
| **Redraw after a parametric edit** | **0.74 ms** |
| **Redraw after a graphic edit** | **0.84 ms** |

Against a Slint `Path` with the same simplified points, through Slint's software renderer:

| Variant | Build | Software-renderer frame | Total from the edit |
|---|---:|---:|---:|
| **tiny-skia image** (chosen) | 707 µs draw | 759 µs | **1.50 ms** |
| Slint `Path` | 215 µs path string | 2163 µs | 2.41 ms |

The first tiny-skia version took 3.9 ms to draw. The time went down in these steps:

| Change | Saved |
|---|---:|
| Grid drawn by Slint instead of semi-transparent rectangles in tiny-skia | 0.8 ms |
| Two reused buffers, clearing only the rows drawn last time, instead of a fresh zeroed buffer | 0.75 ms |
| Combined curve as a 1 px hairline instead of 1.25 px (680 → 156 µs) | 0.5 ms |
| Fill without anti-aliasing (340 → 215 µs) | 0.1 ms |

Simplifying the polylines to within 0.25 px (Ramer–Douglas–Peucker, about 65 µs for both curves) shrinks them from 1920 points to 50–250. Evaluating a curve costs one logarithm per point: the squared magnitudes are multiplied stage by stage first (`response::cascade_db_into`).

### Idle and hidden

With `RUST_LOG=oxitone::render=debug` every rendered frame is logged (FemtoVG renderer, Mesa llvmpipe under Xvfb):

- Start-up: 7 frames.
- 5 s idle: 0 frames.
- Window unmapped while device events arrived (a sink added, the default changed): 0 frames.

Frames appear only for changes to what is shown and for pointer interaction.

M5, with the window hidden through the tray (the release build with LTO, Xvfb, openbox):

- 0 frames while hidden, also while sinks were added and removed. A minimised window rendered nothing either.
- CPU time per thread over 30 s, from `/proc/<pid>/task/*/stat` (10 ms resolution), while a 1 kHz tone played through the +12 dB profile:

| Thread | Window hidden | Window shown, idle |
|---|---:|---:|
| `pw-data-loop` (the audio callback) | 20 ms (0.07 %) | 30 ms (0.10 %) |
| main (Slint), `oxitone-pw`, `oxitone-saver`, `oxitone-signals` | 0 ms | 0 ms |
| zbus, `async-io`, `oxitone-tray-host`, ksni | 0 ms | 0 ms |
| Mesa `llvmpipe` render threads | 0 ms | 0 ms |

With the window hidden, the only CPU use is audio processing, which is the M5 acceptance criterion. A second launch handing over to the running instance took 9 ms from start to exit.

M6, with both pipelines processing (the release build, Xvfb, no window manager): a stereo 1 kHz tone played through OxiTone Output (+6 dB profile) while `pw-record` recorded OxiTone Input (+12 dB profile), 30 s per column:

| Thread | Window hidden | Window shown, idle |
|---|---:|---:|
| `pw-data-loop` (both filters' callbacks) | 60 ms (0.20 %) | 60 ms (0.20 %) |
| main (Slint) and the other six `oxitone` threads, `oxitone-pw`, `oxitone-saver`, `oxitone-signals`, `oxitone-tray-host` | 0 ms | 0 ms |
| zbus, `async-io`, `blocking-1`, Mesa `llvmpipe` | 0 ms | 0 ms |

0 frames were rendered in either 30 s period. The data-loop time covers two chains in this run, against one in M5. While nothing records from OxiTone Input, the input chain and the capture device stay idle (D52), so the input pipeline costs nothing then.


M7, the AppImage on `debian:sid` (its libpipewire 1.6 against the test session's PipeWire 1.0.5 daemon), window shown and idle, a stereo tone through OxiTone Output (+12 dB, measured), OxiTone Input on but not recorded, 30 s:

| Thread | CPU |
|---|---:|
| `data-loop.0` (the audio callback; PipeWire 1.6's name for `pw-data-loop`) | 30 ms (0.10 %) |
| main (`AppRun`), `oxitone-pw`, `oxitone-saver`, `oxitone-signals`, `oxitone-tray-host`, zbus, `async-io`, `blocking-1`, Mesa `llvmpipe` | 0 ms |

Packaging changes nothing at run time: the AppImage runs the same binary from its mount (or, with `APPIMAGE_EXTRACT_AND_RUN`, from an extracted copy). Package sizes: `.deb` 7.1 MB, `.rpm` 7.7 MB, AppImage 10.2 MB (zstd squashfs plus the runtime).
