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

## Dynamics core

`cargo test --release -p oxitone-dsp --test dynamics_timing -- --nocapture`. One group, a 1 kHz tone with a 4:1 compressor curve, quantum of 1024 frames at 48 kHz (budget 21 333 µs). Best of 3000 quanta, development container (±15 % between runs):

| Configuration | 2 ch | 8 ch |
|---|---:|---:|
| Peak detector | 7.5 µs (0.035 %) | 8.4 µs (0.039 %) |
| RMS + sidechain high-pass | 14.9 µs (0.070 %) | 32.2 µs (0.151 %) |
| Peak + 2 ms lookahead | 14.4 µs (0.067 %) | 20.9 µs (0.098 %) |
| RMS + high-pass + lookahead | 22.3 µs (0.104 %) | 41.8 µs (0.196 %) |

The detector and the gain apply scale with channels, the gain computer and ballistics do not, so 8 channels cost 1.1 to 2.2 times stereo. Fast `log2` and `exp2` against `std`, best of 3000 blocks of 1024 values: 0.46 ns against 2.91 ns, and 0.55 ns against 2.32 ns per value (D82). The dynamics core allocates nothing (`tests/dynamics_no_alloc.rs`).

## Bass enhancer

`cargo test --release -p oxitone-core --test bass_timing -- --nocapture`. Default settings (Amount 50 %, Scope 120 Hz, Floor 30 Hz, Drive +6 dB), pink noise at −18 dBFS, quantum of 1024 frames at 48 kHz (budget 21 333 µs). Best of 3000 quanta, development container (±15 % between runs):

| State | 2 ch | 8 ch |
|---|---:|---:|
| Bypassed (asleep) | under 0.1 µs | 0.1 µs |
| Active | 20.1 µs (0.094 %) | 53.2 µs (0.249 %) |

The compensation (D85) runs once per distinct setting on every edit, on the control side: 3.3 ms best of 5. It does not run on the audio thread. The processor allocates nothing (`tests/bass_no_alloc.rs`). Live, the release app with the bass page visible and streaming rendered 309 frames in 5 s, and none in the other states (the table in the next section).

## Noise gate

`cargo test --release -p oxitone-dsp --test gate_timing -- --nocapture`. Quantum of 1024 frames at 48 kHz (budget 21 333 µs), best of 3000, development container (±15 % between runs):

| State | 2 ch | 8 ch |
|---|---:|---:|
| Open | 14.03 µs (0.066 %) | 30.98 µs (0.145 %) |
| Closed | 14.56 µs (0.068 %) | 31.81 µs (0.149 %) |
| Moving (opening and closing) | 14.05 µs (0.066 %) | 31.03 µs (0.145 %) |
| Bypassed (asleep) | 0.02 µs | 0.03 µs |

The cost is the detector, the sidechain filter and the per-sample state machine; the gain apply is skipped for a block that stays at unity. The gate allocates nothing (`tests/gate_no_alloc.rs`, `tests/noise_gate_no_alloc.rs`). Live, the release app with the gate page visible and streaming rendered 311 frames in 5 s, and none with no audio, on another page, minimised or after the audio stopped.

## Limiter

`cargo test --release -p oxitone-dsp --test limiter_timing -- --nocapture`. Quantum of 1024 frames at 48 kHz (budget 21 333 µs), best of 3000, development container (±15 % between runs), one channel group:

| State | 2 ch | 8 ch |
|---|---:|---:|
| Idle (nothing over the ceiling) | 3.34 µs (0.016 %) | 11.72 µs (0.055 %) |
| Limiting, 2 ms | 18.43 µs (0.086 %) | 27.99 µs (0.131 %) |
| Limiting, lookahead Off | 18.69 µs (0.088 %) | 21.77 µs (0.102 %) |
| Limiting, auto release | 20.93 µs (0.098 %) | 31.38 µs (0.147 %) |
| Limiting, true peak | 26.04 µs (0.122 %) | 60.29 µs (0.283 %) |
| Bypassed | 0.02 µs | 0.03 µs |

The gain computer runs once per channel group, so separate groups and an LFE each add about the 2-channel cost. The idle path took 15.90 and 23.86 µs before it skipped the gain computer. The limiter allocates nothing on the audio thread (`tests/limiter_no_alloc.rs`). During the 10 ms change-over (plus the warm-up of one lookahead) two limiters run. Live, the release app with the limiter page visible and streaming rendered 307 frames in 5 s, and none with no audio, on another page, minimised or after the audio stopped.

## Auto gain

`cargo test --release -p oxitone-dsp --test auto_gain_timing -- --nocapture`. Quantum of 1024 frames at 48 kHz (budget 21 333 µs), best of 3000, development container (±15 % between runs), one channel group. *Block end* is a quantum in which a 100 ms loudness block completes (about one in five).

| State | 2 ch | 8 ch | 2 ch, block end | 8 ch, block end |
|---|---:|---:|---:|---:|
| Unity gain | 8.62 µs (0.040 %) | 33.73 µs (0.158 %) | 14.59 µs | 56.55 µs |
| Steady gain | 8.51 µs (0.040 %) | 33.79 µs (0.158 %) | 14.28 µs | 56.66 µs |
| Ramping | 9.30 µs (0.044 %) | 34.05 µs (0.160 %) | 15.72 µs | 56.82 µs |
| Bypassed | 0.02 µs | 0.04 µs | 0.03 µs | 0.04 µs |

Nearly all of it is the K-weighting filter of the loudness crate; separate groups split the channels between analysers. It allocates nothing on the audio thread (`tests/auto_gain_no_alloc.rs` in `oxitone-dsp` and `oxitone-core`). Live, the release app with the auto gain page visible and streaming rendered 311 frames in 5 s, and none with the audio stopped, on another page, minimised or hidden.

### Loudness crates

Measured for D98 with a counting allocator (neither allocates), 1024-frame quanta, best of 3000, every channel measured. *Add* feeds a quantum, *query* reads the loudness.

| Rate, channels | `ebur128` S: add / query | `ebur128` M + 100 ms: add / query | `ebur128-stream`: add / query |
|---|---:|---:|---:|
| 48 kHz, 2 ch | 9.05 / 192 µs | 8.30 / 6.2 µs | 10.11 / 0.09 µs |
| 48 kHz, 8 ch | 36.3 / 777 µs | 36.3 / 22.4 µs | 30.2 / 0.09 µs |
| 192 kHz, 2 ch | 8.34 / 768 µs | 9.05 / 22.6 µs | 10.15 / 0.09 µs |
| 192 kHz, 8 ch | 34.6 / 3180 µs | 33.1 / 90.3 µs | 30.1 / 0.09 µs |

A query runs once per 100 ms block.

## Compressor

`cargo test --release -p oxitone-core --test compressor_timing -- --nocapture`. The plugin's processor at *Medium*, one group, quantum of 1024 frames at 48 kHz (budget 21 333 µs), best of 3000, development container (±15 % between runs):

| State | 2 ch | 8 ch |
|---|---:|---:|
| Compressing | 18.37 µs (0.086 %) | 32.59 µs (0.153 %) |
| Under the threshold | 16.88 µs (0.079 %) | 31.38 µs (0.147 %) |
| Peak detector, compressing | 16.51 µs (0.077 %) | 30.90 µs (0.145 %) |
| Bypassed and settled | 0.04 µs | 0.05 µs |

The cost does not depend on whether the level is over the threshold. Separate groups each add a gain computer. The compressor allocates nothing on the audio thread (`tests/compressor_no_alloc.rs`). Live, the release app with the compressor page visible and streaming rendered 312 frames in 5 s, and none with the audio stopped, on another page, minimised or hidden.

## Noise reduction

`cargo test --release -p oxitone-core --test noise_reduction_timing -- --nocapture`. The plugin's processor at 100 % strength on pink noise, quantum of 1024 frames, 3000 rounds, development container with AVX2 (±15 % between runs). A quantum holds two or three 10 ms frames, so the best is a quantum with two and the mean is what the filter costs.

| Rate, state | 2 ch best | 2 ch mean | 8 ch best | 8 ch mean |
|---|---:|---:|---:|---:|
| 48 kHz | 245 µs | 305 µs (1.43 %) | 1062 µs | 1275 µs (5.98 %) |
| 44.1 kHz, resampled | 272 µs | 369 µs (1.59 %) | 1166 µs | 1590 µs (6.85 %) |
| 96 kHz, resampled | 137 µs | 170 µs (1.59 %) | 553 µs | 701 µs (6.57 %) |
| Bypassed | 0.03 µs | 0.03 µs | 0.04 µs | 0.04 µs |

That is about 0.7 % of a core per channel at 48 kHz. The AVX2 kernels are picked at run time (`oxitone-rnnoise-sys/tests/rnnoise.rs`); on SSE2 alone a frame takes 1.5 times as long (D111). Building the processor, on the control side, takes 0.4–0.7 ms for 2 channels and 1.8–2.9 ms for 8. The delay is 30 ms at 48 kHz. Nothing allocates on the audio thread.

## Meters

The audio thread's cost is one relaxed `AtomicU32` store per published value per quantum (D81). Checked on the release build in Xvfb (llvmpipe, no GPU), a stereo tone through the test probe:

| State | Frames rendered in 5 s | App CPU (10 s, one core) |
|---|---:|---:|
| No audio, meter page shown | 0 | 0.1 % |
| Streaming, another page shown | 0 | 0.1 % |
| Streaming, meter page shown | 310 (62 fps) | 79 % |
| Streaming, window minimised | 0 | 0.2 % |
| Audio stopped, meter page shown | 0 | not measured |

The 79 % is software rendering: FemtoVG on llvmpipe repaints the whole 1180 × 800 window at 62 fps. It is an upper bound for a page with meters, which on a GPU costs far less, but it has not been measured on one.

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

## The input chain (M16)

The *Microphone* built-in: noise reduction, noise gate, a flat graphic EQ, auto gain, compressor and limiter (2 ms lookahead).

Per quantum of 1024 frames at 48 kHz (budget 21 333 µs), pink noise at −20 dBFS, mean and best of 3000 (`cargo test --release -p oxitone-core --test voice_chain_timing -- --nocapture`):

| Channels | Mean | Best | Share of budget |
|---:|---:|---:|---:|
| 1 | 238 µs | 155 µs | 1.1 % |
| 2 | 488 µs | 288 µs | 2.3 % |

End to end, the release build with its window hidden, a mono virtual microphone playing speech and `pw-record` on OxiTone Input, CPU time of every thread over 30 s from `/proc`:

| Profile | `pw-data-loop` | All other threads |
|---|---:|---:|
| *Microphone* | 600 ms (2.00 %) | 0 ms |
| *Flat* | 30 ms (0.10 %) | 0 ms |

Latency the chain adds at 48 kHz: **1536 frames (32 ms)**, reported and measured. Noise reduction is 1440 of them and the limiter's lookahead 96; the other plugins add none.

## Stem separation (M17)

### On a desktop

`stems-bench`, `htdemucs_6s` with the real weights, 44.1 kHz stereo, f32. GeForce RTX 3080 Ti (12 GB, driver 620.70.10, CUDA toolkit 13.5) that also drives the desktop, with 2.3 GB of its memory in use; Core i7-14700KF **with turbo off** (3.4 GHz), 62 GB. Time per pass in ms after three warm-up passes, one process per row, nothing else running. 200 passes on the GPU, 100 for ONNX Runtime, 50 for OpenVINO.

| Engine | Window | Best | Median | 99th percentile | First pass, empty caches | First pass, filled caches |
|---|---:|---:|---:|---:|---:|---:|
| Burn CUDA, autotune | 5 s | 121 | 123 | 135 | about 400 s | 0.19 s |
| Burn Vulkan, autotune, patched (D127) | 7.8 s | 338 | 428 | 580 | 65 s | 27 s |
| | 5 s | 224 | 280 | 322 | 70 s | 22 s |
| | 3 s | 138 | 169 | 215 | 56 s | 19 s |
| | 2 s | 97 | 119 | 174 | 62 s | 22 s |
| ONNX Runtime 1.32, 20 threads | 7.8 s | 1040 | 1047 | 1052 | | 1.2 s |
| | 5 s | 580 | 586 | 721 | | 0.8 s |
| | 3 s | 398 | 401 | 406 | | 0.5 s |
| | 2 s | 210 | 262 | 265 | | 0.3 s |
| OpenVINO 2026.5.1, from Python, without the transforms | 7.8 s | 793 | 798 | 833 | | |
| | 5 s | 437 | 440 | 447 | | |
| | 3 s | 229 | 230 | 237 | | |
| | 2 s | 139 | 140 | 143 | | |

- CUDA at the other windows was timed only in a build with D127's patch and CUDA's fast maths off: median 196, 120, 75 and 50 ms for 7.8, 5, 3 and 2 s, 99th percentile 215, 127, 77 and 54 ms.
- Autotune is what makes the GPU fast. Without it, a 5 s window took 1949 ms on Vulkan and 1862 ms on CUDA (medians of 10). Fusion made Vulkan slower: 328 against 278 ms.
- The caches are Burn's autotune results, its compiled CUDA kernels (off by default, `cubecl.toml`) and the driver's shader cache. Burn has no kernel cache for Vulkan, which is why its first pass stayed slow (D134 adds one).
- Memory at 5 s: 1.6 GB on the card with Vulkan and 1.5 GB with CUDA, over the idle desktop. RAM: 0.9 GB with Vulkan, 0.6 GB with CUDA, 2.9 GB with ONNX Runtime.
- ONNX Runtime at 5 s, medians of 20: 586 ms with 20 threads, 620 ms with 8, 714 ms with 28.
- The two CPU libraries on the bare network from Python, 5 s, three fresh processes each. Start is importing, loading the model and the first pass:

  | | Start | Median pass | Peak RAM |
  |---|---:|---:|---:|
  | ONNX Runtime | 1.1 to 1.3 s | 542 to 623 ms | 2.9 GB |
  | OpenVINO | 1.8 to 1.9 s | 447 to 448 ms | 0.8 GB |
  | OpenVINO, model cache filled (131 MB) | 1.0 s | 445 to 451 ms | 0.8 GB |
- Burn's `cpu` engine did not finish one 2 s window in 100 s without autotune, or in minutes with it.

Agreement with the official code: largest absolute difference over all stems, one window each of "Vibe Ace" from 0:20 and "Let's Go Fishin'" from 1:00. The limit is 1e-3.

| Engine | 7.8 s | 5 s | 3 s | 2 s |
|---|---:|---:|---:|---:|
| Vulkan f32, no autotune | 1.5e-4 | 2.0e-4 | 8.0e-5 | 1.8e-4 |
| Vulkan f32, autotune, as released | **2.4e-1** | 2.1e-6 | 2.2e-6 | **8.8e-3** |
| Vulkan f32, autotune, patched (D127) | 2.8e-6 | 2.0e-6 | 3.6e-6 | 2.9e-6 |
| CUDA f32, no autotune | **3.1e-3** | **1.2e-3** | **1.4e-3** | **1.7e-3** |
| CUDA f32, autotune | **2.1e-3** | **1.7e-3** | **1.5e-3** | **2.3e-3** |
| ONNX Runtime f32 | 8.0e-5 | 9.9e-5 | 3.3e-5 | 6.8e-5 |
| Vulkan and CUDA f16 | NaN | NaN | NaN | NaN |

- The row "as released" was measured with fusion on; without it, 7.8 and 2 s fail in the same way.
- CUDA's difference is roughly 45 to 50 dB below the loudest stem's peak. Turning off its fast maths did not remove it (2.2e-3 at 5 s), nor did excluding any one family of kernels. The cause is not known. For scale, streaming with a 5 s window already leaves an error 24 to 31 dB below the mix against offline separation.
- OpenVINO was compared with ONNX Runtime on the bare network at 5 and 2 s: at most 4e-5 apart.

### In the cloud container

`stems-bench`, `htdemucs_6s`, 44.1 kHz stereo, f32. Development container: Intel Xeon at 2.1 GHz (AVX-512, AMX), 2 shared vCPUs, 8 GB. Timed with random weights, which cost the same as real ones; the timings say little about a desktop CPU.

Time per pass in ms after three warm-up passes. ONNX Runtime 1.32 over 100 passes:

| Window | Best | Median | 99th percentile | First pass | Peak RAM |
|---:|---:|---:|---:|---:|---:|
| 7.8 s | 2503 | 3035 | 3536 | 3582 | 4697 MB |
| 5 s | 1456 | 1688 | 2135 | 2109 | 2859 MB |
| 3 s | 800 | 970 | 1198 | 1119 | 1712 MB |
| 2 s | 523 | 666 | 839 | 738 | 1166 MB |

Burn 0.20.1 NdArray (multi-threaded, SIMD): 20 898 best and 23 637 median for 2 s (10 passes), 25 586 and 27 153 for 3 s (5 passes). Too slow by a factor of over 25, so the longer windows were not timed.

For comparison, from Python on the same machine, median of 30. The OpenVINO rows leave out the transforms:

| Window | PyTorch 2.16 | OpenVINO f32 | OpenVINO bf16 |
|---:|---:|---:|---:|
| 7.8 s | 2346 | 1926 | 1271 |
| 5 s | 1570 | 1035 | 600 |
| 3 s | 675 | 605 | 349 |
| 2 s | 442 | 476 | 257 |

bf16 is fast here because of AMX, which desktop CPUs do not have.

### Agreement with the official code

Largest absolute difference over all stems, real weights (SHA-256 in the crate's README), 7.8 to 2 s of "Let's Go Fishin'" from 0:40. The limit is 1e-3.

| Window | Burn NdArray | ONNX Runtime |
|---:|---:|---:|
| 7.8 s | 2.9e-5 | 2.9e-5 |
| 5 s | 1.8e-5 | 1.9e-5 |
| 3 s | 1.3e-5 | 1.4e-5 |
| 2 s | 2.8e-6 | 2.8e-6 |

Random weights with raised layer scales gave at most 2.2e-4. The difference first appears after the network's input normalisation, which sums millions of f32 values, and grows with the window.

### Streaming quality

`tools/stream.py` with the official code and real weights, 50 ms crossfade, on "Let's Go Fishin'" (Karissa Hobbs, CC BY; vocals, drums, bass, guitar), "Vibe Ace" (Kevin MacLeod, CC BY; piano, drums, bass) and a drum and bass excerpt of "Choice" (Admiral Bob, CC BY-NC), 20, 20 and 15 s. The reference is offline separation at the full window, not the true stems.

Offline separation differs from itself when its windows start 2 s earlier. The SI-SDR columns show the loss against that, in dB, averaged over the tracks that have the stem (hop 0.5 s):

| Window | Lookahead | Drums | Bass | Other | Vocals | Guitar | Piano | Mean |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 7.8 s | 1 s | −1.1 | −2.8 | −1.8 | −1.9 | −4.2 | −3.1 | −2.5 |
| 5 s | 0.25 s | −1.3 | −3.7 | −3.9 | −2.6 | −5.4 | −3.4 | −3.4 |
| **5 s** | **0.1 s** | −1.9 | −4.4 | −3.9 | −2.3 | −5.6 | −3.7 | −3.7 |
| 5 s | 0 | −2.6 | −4.8 | −4.1 | −2.6 | −5.9 | −3.8 | −4.0 |
| 3 s | 0.25 s | −4.3 | −5.7 | −9.6 | −5.8 | −7.0 | −5.1 | −6.3 |
| 3 s | 0.1 s | −4.5 | −6.0 | −9.4 | −5.0 | −7.3 | −5.1 | −6.2 |
| 2 s | 0.25 s | −6.7 | −8.2 | −11.6 | −5.5 | −8.6 | −6.5 | −7.9 |

What is left after removing one stem, its error against the offline result relative to the mix, in dB:

| Setting (hop 0.5 s) | Vocals | Guitar | Drums | Piano |
|---|---:|---:|---:|---:|
| offline against itself | −29.7 | −28.2 | −34.6 | −29.6 |
| 5 s, lookahead 0.1 s | −27.5 | −24.1 | −31.2 | −25.1 |
| 3 s, lookahead 0.1 s | −24.8 | −20.7 | −29.0 | −24.6 |
| 2 s, lookahead 0.25 s | −24.4 | −18.5 | −26.5 | −23.4 |

- By ear (the user, two songs; offline, 5 s and 3 s versions): all sound very reasonable. Piano removal is less effective, as expected, but still very acceptable.
- The window decides the quality. 5 s is close to 7.8 s; 3 and 2 s are clearly worse.
- Hops of 0.25, 0.5 and 1 s differ by less than 0.3 dB on average at 5 s.
- With a hop of 0.1 s everything delivered lies near the window's end, which shows the cost of the lookahead ("Let's Go Fishin'", 10 s, 5 s window): against 0.25 s, a lookahead of 0.1 s loses up to 0.9 dB per stem, 0.05 s up to 2.0 dB, and none up to 3.6 dB.

### Build cost

Rust 1.97, release with LTO, clean, 2 vCPUs, dependencies already downloaded. Sizes are for `stems-bench`.

| Engine | Build | Binary | Run-time libraries |
|---|---:|---:|---|
| ONNX Runtime | 1 min 30 s | 2.4 MB | `libonnxruntime.so`, 35 MB |
| Burn Vulkan, with fusion and autotune | 9 min 2 s | 31 MB | the GPU driver |

On the desktop (Rust 1.100, 28 threads, `tools/build.sh`):

| Engine | Build | Binary | Run-time libraries |
|---|---:|---:|---|
| ONNX Runtime | 33 s | 2.4 MB | `libonnxruntime.so`, 35 MB |
| Burn Vulkan, autotune | about 4 min | 25 MB | the GPU driver |
| Burn CUDA, autotune | about 4 min | 20 MB | the GPU driver, and from the CUDA toolkit `libnvrtc` and the headers (`CUDA_PATH`) |
| Burn `cpu` | about 3 min | 167 MB | |

The Burn builds with autotune only ran next to three others, so their times are upper bounds. OpenVINO's Python package holds 175 MB of libraries. `cudarc` 0.18.2 knows CUDA up to 13.1 and stops the build if a newer `nvcc` is on the path; `CUDARC_CUDA_VERSION=13010` avoids that, and the binary runs with 13.5.

Burn 0.20 declares Rust 1.89 and `ort` 2.0.0-rc.15 declares 1.92; neither was tried with those versions.

### Not measured
- AMD and Intel GPUs: none is available to the project (D144). The CPU with turbo on.
- CUDA with the libraries from PyTorch's packages in place of the toolkit.
- The GPU while a game or video uses it (out of scope, D144).
- Quality against true stems: the reference is the model's own offline output.
- The 7.8 s window at lookaheads under 0.25 s, and a 0.1 s hop on more than one track.

## Streaming stem removal (M18)

`stems-bench play` on the desktop of M17's measurements: the audio thread is simulated by a paced loop, 48 kHz and blocks of 1024 unless noted, 5 s window, 0.1 s lookahead. The delay is measured by finding the shift at which output and input are identical.

### Engine start

First pass, and largest difference from the official code's stored sums in the self-test (limit 5e-4). Other programs were running during the first starts, so those times are rough.

| Engine | Window | Empty caches | Filled caches | Self-test |
|---|---:|---:|---:|---:|
| CUDA | 7.8 s | 30 s | 0.63 s | 1.5e-4 |
| | 5 s | 521 s | 0.30 s | 8.1e-5 |
| | 3 s | 12 s | 0.25 s | 7.5e-5 |
| | 2 s | 113 s | 0.21 s | 3.6e-5 |
| Vulkan | 7.8 s | 11 s | 0.65 s | 4.5e-8 |
| | 5 s | 84 s | 0.42 s | 4.5e-8 |
| | 3 s | 1.3 s | 0.29 s | 4.5e-8 |
| | 2 s | 29 s | 0.21 s | 4.5e-8 |
| ONNX Runtime | 5 s | | 0.92 s | 9.7e-7 |
| | 2 s | | 0.37 s | 3.6e-7 |

- The windows were tuned one after the other, 5 s first, and later ones reuse some of its results.
- Without the kernel store (D134) Vulkan's first pass took 21.6 s at every start: 13.2 s to compile 138 kernels and 8.2 s to create pipelines.
- Unpatched Burn fails the self-test on Vulkan with 3.0e-3 at 2 s and 1.8e-3 at 7.8 s.
- CUDA returns an error without a toolkit, with one that lacks its headers, and with a `libnvrtc` that does not load.

### In a stream

| 60 s with the default settings | CUDA | Vulkan | ONNX Runtime (45 s) |
|---|---:|---:|---:|
| Hop | 0.253 s | 0.507 s | 1.053 s |
| Pass, median | 122 ms | 231 ms | 647 ms |
| Pass, 99th percentile | 132 ms | 244 ms | 674 ms |
| Pass, slowest | 133 ms | 250 ms | 674 ms |
| Late hops | 0 | 0 | 0 |
| Least time to spare | 62 ms | 135 ms | 89 ms |
| Delay, reported and measured | 582 ms | 1013 ms | 1942 ms |
| Ready, caches filled | 2.1 s | 16.2 s | 2.2 s |

| One hour with the default settings | CUDA | Vulkan |
|---|---:|---:|
| Passes | 14210 | 7105 |
| Pass, median | 122 ms | 231 ms |
| Pass, 99th percentile | 132 ms | 241 ms |
| Pass, slowest | 139 ms | 252 ms |
| Late hops | 0 | 0 |
| Least time to spare | 62 ms | 135 ms |
| Delay, reported and measured | 582 ms | 1013 ms |
| Resident memory, after 5 min and at the end | 564, 565 MiB | 842, 849 MiB |
| Card memory in use, desktop included | 3.9 GiB | 4.2 GiB |
| Card temperature, highest | 43 °C | 48 °C |

- The hours ran one after the other on an otherwise idle desktop with filled caches. Resident memory moved in steps, not steadily: CUDA held 41 MiB more for some minutes and gave it back, and Vulkan gained about 7 MiB in its last 25 minutes.
- Every measured delay equals the reported one: at 44.1, 48 and 96 kHz and blocks of 441, 1024 and 256, with a 2 s window, and after every change of settings.
- `calibrate` on CUDA ended at a hop of 0.187 s, a delay of 469 ms, without a late hop in the 35 s after. With a 2 s window, a hop of 0.147 s ran for 14 s without one, at 401 ms.
- 280 s of changing settings half a second after the last change took effect, three rounds of both engines, two windows, one and two shifts: no late hop, and no step between samples larger than the track's own. The process used 3.2 to 3.6 GB on the card in every round, because Burn and the driver keep some of an unloaded engine's memory.
- `strace` of the audio thread on CUDA shows no system calls from `process` but one 8-byte write to the `eventfd` per hop.
- **CPU load:** while Rust was compiling on every core, CUDA was late in 22 of 47 hops. The worker submits hundreds of kernels per pass, at nice 10. Passes went from 134 to 287 ms.

Vulkan slows down once per start (D140). Hops that came late after the engine was heard, at a hop of 0.5 s, for three ways to begin:

| | First start of a program | Second | Third and later |
|---|---:|---:|---:|
| Heard at once | | 3, 3, 3 | 3, 3, 3, 4 |
| 30 hops first, as it is now | 0, 3 | 3, 4 | 0, 0, 0 |
| 30 or 60 passes back to back first | 0 to 3 | 0 to 3 | 0 |

### What shifts bring

Simulated with the official code: 5 s window, 0.5 s hop, 0.1 s lookahead, 15 s from 0:12 of two tracks. Mean SI-SDR against offline separation rises by about 0.5 dB with two shifts and 1.1 dB with four. Single stems lose up to 1.5 dB. The crossfade inside the lookahead costs about 0.1 dB and saves 50 ms of delay.

### Not measured

- AMD and Intel cards: none is available to the project (D144, and M20 in `docs/plan.md`). Nvidia drivers other than 620.70.10.
- Streaming on a CPU with turbo on. Streaming next to a game or a video is out of scope (D144).
- A real audio callback: the audio thread was a paced loop in the same process, without PipeWire.
- How two and four shifts sound. Only the numbers above exist.

## Stem removal in the app (M19)

The release build with LTO, live through PipeWire 1.6.12 and WirePlumber 0.5.21 on the desktop of M17's measurements: a session of its own with null sinks at 48 kHz, Xvfb, and music playing throughout. A language-model server of the user was loaded, with 0.3 GB of the card, and idle.

### Delay

One recorder with four inputs takes what enters OxiTone and what reaches the device in the same cycle, and the shift is found by cross-correlation. With nothing removed, output and input are then identical in every sample.

| Default settings | Reported ProcessLatency | Measured | |
|---|---:|---:|---:|
| CUDA, 48 kHz | 28960 | 28960 | 603 ms |
| Vulkan, 48 kHz | 49632 | 49632 | 1034 ms |
| CPU, 48 kHz | 94240 | 94240 | 1963 ms |

- Also equal at 44.1, 48 and 96 kHz (49000, 53792 and 105536 frames with a hop of 0.44 s and 0.3 s of lookahead), with a missing model, and in every failure below.
- 5.1 at the default settings: 89888 frames on CUDA (1873 ms), 171488 on Vulkan (3573 ms) and 351008 on the CPU (7313 ms), as reported, in every channel, with each channel identical to its input. No late hop in about a minute each.
- One reading of 16 taken within three seconds of a start was off and was not seen again in 16 more, nor in the checks every five minutes below. Its cause is not known.

### Long runs

| | Vulkan, 30 min | CUDA, 30 min | CPU, 10 min |
|---|---:|---:|---:|
| Late hops | 0 | 0 | 0 |
| Resident memory, first and last minute | 1127, 1127 MiB | 626, 679 MiB (at most 744) | 3068, 3069 MiB |
| Card memory | 1642 MiB | 1536 MiB | |
| Load average of the whole machine | 0.6–1.4 | 0.7–1.0, 3.2 in the last minute | 4–9 |
| CPU time | 0.56 cores | 0.52 cores | 6.3 cores |

The Vulkan run used the build before the memory fixes below, which do not touch the stream.

### Changes while playing

A 220 Hz sine through CUDA, with the device's input recorded and searched for steps larger than 1.1 times the sine's own. None were found at any of these: amounts from 0 to 100 % and back, lookahead, crossfade, hop, two shifts and undo, reordering in both directions, bypass and back, window 5 → 3 → 5 s, profile Music and back. The engine was loaded again only for a new window and after a bypass, a profile without the plugin, or the pipeline's switch.

Changing the device or forcing the graph's rate interrupts the audio, on `develop` as well. With the plugin on, the interruption is heard a second time after the delay.

### Memory and start-up

| 9 starts each, median (range) | `develop` | M19, plugin bypassed |
|---|---:|---:|
| Until the audio node exists | 42 ms (40–47) | 43 ms (40–47) |
| Until the first frame | 676 ms (672–686) | 679 ms (669–700) |
| Resident memory | 185 MiB (184–185) | 187 MiB (187–189) |
| Binary | 24.7 MB | 55.0 MB |

| Three rounds of on and off | Resident, on | Resident, off | Card, on | Card, off |
|---|---:|---:|---:|---:|
| CUDA | 696–776 MiB | 606–614 MiB | 1536 MiB | 256 MiB |
| Vulkan | 919–989 MiB | 864–882 MiB | 1840 MiB | 1040 MiB |
| CPU | 3096–3156 MiB | 231–236 MiB | | |

- Before the fix (D148), CUDA kept 1.5 GB of the card while bypassed.
- Vulkan's 1040 MiB belong to the driver. In a test program 34 MiB stayed after three passes, and about 1 GB once the driver had compiled the kernels again, at passes 13 to 50.

### First starts, failures and system calls

- An empty cache on Vulkan: 70 s until settling, 15 s of settling, while the original played. Quitting 18 s into CUDA's first tuning took 0.16 s and handed the default device back.
- Each of these left the original playing at the reported delay, with a reason in the view and the program alive: no model, a damaged model, no CUDA toolkit, no Nvidia card, no Vulkan driver, only a software Vulkan device, no ONNX Runtime, and a full card on CUDA. In the last two GPU cases Burn panicked for real. With 700 MiB of the card free, Vulkan did not fail but settled in 57 s instead of 15.
- A hop of 0.12 s on CUDA was reported as too slow within 25 s, and the hop offered was off by a hair (0.213, then 0.227 s), because with longer pauses the card clocks down; 10 % are now added to it. With two shifts that gave 0.44 s on CUDA (a delay of 921 ms) and 0.773 s on Vulkan (1487 ms), and both held for 30 s. With four, measured before the margin, 0.76 s (1465 ms) and 1.373 s (2507 ms). `calibrate` gave 0.227 s, a delay of 558 ms.
- `strace` of the audio thread for 20 s on Vulkan: 39 writes to the plugin's `eventfd`, one per hop. All other calls are PipeWire's own wake-ups.
- Frames rendered: 0 in 30 minutes with the view open and Vulkan running, 0 while hidden, also through device changes, and 0 with the music stopped.

### Not measured

- AMD and Intel cards, other Nvidia cards and drivers (D144).
- A real sound card: the devices were null sinks. No one has listened to any of this yet.
- 5.1 for longer than a few minutes.
- CUDA's first start inside the app to its end. M18 measured 521 s.

## Four stems (M21)

`htdemucs` besides `htdemucs_6s`, on the desktop of M17's measurements, driver 620.70.10. The language-model server was loaded and idle. "Before" is `develop` at 54c1b2a.

### Agreement with the official code

Largest absolute difference over the four stems, two tracks as in M17. The limit is 1e-3.

| Engine | 7.8 s | 5 s | 3 s | 2 s | Self-test, all windows |
|---|---:|---:|---:|---:|---:|
| Vulkan | 9.5e-7 | 1.1e-6 | 8.6e-7 | 9.2e-7 | ≤ 7.6e-8 |
| ONNX Runtime | 8.8e-5 | 2.5e-5 | 2.2e-5 | 1.4e-5 | ≤ 4.6e-6 |
| CUDA | **1.5e-3** | 8.9e-4 | 8.4e-4 | 4.9e-4 | ≤ 1.2e-4 |

CUDA is closer than with six stems (up to 2.3e-3).

**A fresh tuning on CUDA can go wrong.** One of the tunings made for this comparison gave stems that were up to 0.5 off at 3 s. The self-test refuses it (0.022; the limit is 5e-4). Two choices of Burn's autotune cause it together, and neither does alone: a 1×1 convolution done as a matrix product (`conv_im2col_1x1`), and the kernel `ordered_double_mma` with 8 rows for the product that results (1024×64 by 64×1024, transposed). With the same tuning, the 5 s window then ended in a kernel that does not compile. This has nothing to do with the number of stems and can happen to either model. (Corrected and fixed since: see "Bad tunings on CUDA".) The choice is stored, so the engine fails again until `~/.cache/oxitone/stems` is deleted. Leaving the kernel out as in D127 would discard every tuning on every machine and may change the speed of six stems, so it was left for a decision.

### Time per pass

5 s window, `stems-bench speed`, median of 25 passes on the CPU, 100 on CUDA and 130 on Vulkan.

| Engine | Six stems, before | Six stems | Four stems | The default hop allows |
|---|---:|---:|---:|---:|
| CUDA | 120, 123 ms | 123, 122 ms | 102, 103 ms | 175 ms |
| Vulkan | 236 ms | 237 ms | 269 ms (best 212) | 350 ms |
| ONNX Runtime | 615, 606 ms | 617, 606 ms | 654, 658 ms | 735 ms |

- Four stems takes 7 % longer on the CPU, 14 % longer on Vulkan and 17 % less on CUDA. So the default hops hold for both.
- Vulkan's times jump between two states, about 215 to 235 and 270 to 285 ms, for the driver compiles the kernels again while they run (D140). One run of 60 passes can show either.
- Memory of the process with four stems: 0.8 GB with CUDA, 0.9 with Vulkan, 3.0 with ONNX Runtime; with six 0.7, 0.8 and 2.9.

### Live

As in "Stem removal in the app": a session of its own, null sinks at 48 kHz, music throughout, and nothing removed while the delay is measured.

| Defaults, four stems | Reported | Measured | |
|---|---:|---:|---:|
| CUDA | 28960 | 28960 | 603 ms |
| Vulkan | 49632 | 49632 | 1034 ms |
| CPU | 94240 | 94240 | 1963 ms |

The same as with six stems. With nothing removed, output and input are identical in every sample.

| Long runs, four stems | Vulkan, 30 min | CUDA, 30 min | CPU, 10 min |
|---|---:|---:|---:|
| Late hops | 0 (2 in a first run, see below) | 0 | 0 |
| Resident memory, start and last minute | 965, 975 MiB | 799, 800 MiB | 3211, 3231 MiB |
| Card memory | 1968 MiB | 1568 MiB | |
| Load average of the whole machine | 0.6–1.3 | 0.6–1.7 | 5–8 |
| CPU time | 0.52 cores | 0.45 cores | 7.2 cores |

**The first start on Vulkan has late hops, with either model.** The first 30-minute run had two, 22 s after the stems were first heard, and none in the 29 minutes after. This is the driver compiling its kernels again (D140), which comes after the 30 unheard hops when its cache knows little of the program. Checked with 75 s per start:

| Driver's cache | Start 1 | Start 2 | Start 3 |
|---|---:|---:|---:|
| Emptied, four stems | 4 late | 0 | 0 |
| Emptied, six stems, `develop` | 2 late | 0 | 0 |

With a filled cache, five starts with four stems and three with six had none. The 30 minutes in the table are a second run with a filled cache.

- **Changes while playing** (CUDA, a 220 Hz sine, nothing removed, steps larger than 1.1 times the sine's own): none through model six → four → six, window, shifts, hop, lookahead, crossfade and "Restore defaults"; the largest was 1.04. The same with three stems at 78 % and the six-stem model, old and new build. The card held at most 1.6 GB for the program at any moment, which is one engine. The original plays for 0.5 to 3 s while a model loads with a filled cache.
- **The four-stem network itself makes steps.** With "other" partly removed from a pure sine, single samples jump by up to 0.02, always at the same place in the network's grid (513 modulo 1024). The official code gives the same steps at the same samples (0.0181 in both), and the six-stem network does not. In music they were not looked for.
- **Failures:** a missing, a damaged and a truncated file of either model leave the original playing at the reported delay, with the reason in the view.
- **Audio thread**, CPU engine, 12 s: 11 writes to the plugin's `eventfd`, one per hop, and PipeWire's own wake-ups.

### Size

| | Before | M21 |
|---|---:|---:|
| Binary | 55.0 MB | 55.9 MB |
| Binary, compressed with `xz -6` as an estimate for the packages | 16.6 MB | 17.3 MB |

The networks without weights for the four windows are 0.7 MB of it.

### Not measured

- AMD and Intel cards, and a real sound card. No one has listened to four stems yet.
- 5.1 with four stems, and rates other than 48 kHz.
- CUDA's first start with an empty cache inside the app, with four stems.
- How often a fresh tuning on CUDA goes wrong (measured since, see "Bad tunings on CUDA").

## Changes of the graph's rate (M22)

PipeWire 1.6.12 and WirePlumber 0.5.21, a session of its own with null sinks and a null source, both pipelines running with music playing and an app recording. The rate was forced with `pw-metadata -n settings 0 clock.force-rate`, in the order 44.1, 96, 48, 96, 44.1 and 48 kHz. The command itself takes 5 to 7 ms.

| Time from the command until | before | M22 |
|---|---:|---:|
| the filters run again | 7–11 ms | 6–9 ms |
| both chains are prepared for the new rate | only at the next event, so one change late | 7–11 ms |

- With stem removal on (CUDA, six stems, defaults), the reported and the measured delay were equal after each of five changes: 26186 frames at 44.1 kHz, 28960 at 48 and 55872 at 96. The engine was loaded once. At one change one hop came late, while a compiler ran on the same machine.
- `strace` of the audio thread: in 6 s at a steady rate no `write` other than PipeWire's own wake-ups, and then one of 8 bytes per pipeline at each of two changes.

### Not measured

- A real sound card, and PipeWire older than 1.6.12.
- The two pipelines at different rates. `clock.force-rate` sets both.

## Bad tunings on CUDA

RTX 3080 Ti, driver 620.70.10, desktop and an idle language-model server running. A fresh tuning means that the choices were deleted and the compiled kernels kept.

### How often a fresh tuning is refused

| | With `ordered_double` | Without |
|---|---:|---:|
| Six stems, 2 s | 2 of 3 | 0 of 4 |
| Six stems, 3 s | 13 of 19 | 0 of 8 |
| Six stems, 5 s (default) | 1 of 6 | 0 of 5 |
| Six stems, 7.8 s | not measured | 0 of 2 |
| Four stems, 3 s | 5 of 6 | 0 of 5 |

- Six refused tunings were reduced to the choices that make a good one fail. All six ended at an `ordered_double` kernel: `mma` with 4 and 8 rows, and `cmma` with 4. One such choice was enough in five; the sixth also needed `conv_im2col_1x1`. M21 had found only `mma` with 8 rows. `cmma` with 8 was not seen failing and is left out with its family.
- Separately, 5 s after a tuning at 3 s panicked 4 times out of 4, with either model, in a convolution (`simple_sync_mma`) that cannot run at that size (D164).

### After the fix

| Start | Result |
|---|---|
| M21's faulty cache, both models, 3 and 5 s | sound, errors up to 1.2e-4 |
| The choices of 3 s put in place of those of 5 s | panics, tuned again once, sound after 6 s |
| The same with `stems-bench play`, 15 s | ready after 6.3 s, 0 late hops |
| Weights changed so that every result is wrong | refused after 3 attempts in 7.1 s, at the next start after 1 in 2.4 s |

Largest difference from the official code, two tracks, all windows: CUDA 2.2e-3 with six stems and 1.7e-3 with four, Vulkan 3.6e-6 and 1.1e-6. CUDA's changes a little with every tuning (up to 2.3e-3 and 1.5e-3 in M21). The delay at the defaults with six stems on CUDA is 27936 frames, measured and reported, before and after.

### Time per pass

5 s window, `stems-bench speed`, medians of two alternating runs, 100 passes on CUDA and 130 on Vulkan.

| | M21 | Now |
|---|---:|---:|
| CUDA, six stems | 134.4, 134.2 ms | 148.3, 133.5 ms |
| CUDA, four stems | 111.2, 112.3 ms | 110.9, 110.5 ms |
| Vulkan, six stems | 246.3, 245.5 ms | 242.1, 240.9 ms |
| Vulkan, four stems | 302.9, 228.3 ms | 220.1, 220.4 ms |

The best passes agree within 6 %, and none is slower now. Single runs of either build can be slower as a whole: about 148 ms on CUDA (in five more runs, one of each build had it and the other three gave 133.6 to 134.4), and 303 for Vulkan's second state (D140). An earlier round on a busy machine was discarded. All are slower than in M21's own table, old build included.

### Tuning again after an update

| Cache | Time of the first start, per model and window |
|---|---:|
| CUDA, kernels compiled for all windows | 5 to 62 s |
| CUDA, kernels compiled for one window only | 40 to 126 s |
| Vulkan, 5 s | 26 s with six stems, 9 s with four |

### Not measured

- Other cards, and a fault that only a second or third tuning heals on a real card.
- The app itself and PipeWire: the starts above are the bench's, which uses the same loader and worker.
- CUDA's first start with an empty cache, which should take as long as before.
- Four stems at 2, 5 and 7.8 s with many fresh tunings, and pass times at windows other than 5 s.

## Report for other graphics cards (M20)

`stems-bench report` on the RTX 3080 Ti, driver 620.70.10, Vulkan, six stems, on an otherwise idle desktop. Two reports, the second from a fresh clone; each took 6 minutes. Their caches were empty at first, the driver's own included. The start times are from the first, and the second differed by at most 4 s.

| Window | First start | Later start | Self-test |
|---|---:|---:|---:|
| 5 s | 71 s | 0.79 s | 4.3e-8 |
| 2 s | 27 s | 0.50 s | 4.9e-8 |
| 3 s | 4.7 s | 0.57 s | 4.4e-8 |
| 7.8 s | 17 s | 0.94 s | 4.6e-8 |

| | First stream | Second stream | Recorded before |
|---|---:|---:|---:|
| Pass, median | 230, 280 ms | 227, 231 ms after calibrating | 231 ms (M18) |
| Late hops | 3, 3 | 0, 0 | 2 to 4 at a first start, then 0 (M21) |
| Slowest passes since the start | 53rd to 57th, 92nd to 95th, up to 676 ms | 17th to 21st in both, up to 619 ms | around the 80th at the first start, the 50th at the second, and 17th to 20th from the third on (D140) |
| Delay, reported and measured | 48608 frames, 1013 ms | 35552, 38816 frames after calibrating | 1013 ms (M18) |
| Shortest hop | | 0.347, 0.387 s | |

The same report with `--engine cuda`: first starts of 341, 101, 29 and 45 s at 5, 2, 3 and 7.8 s, later ones of 1.6 to 2.1 s, errors up to 1.2e-4, a median pass of 134 ms (134 before, "Bad tunings on CUDA"), no late hop, and a delay of 27936 frames, reported and measured. Calibration gave a hop of 0.227 s; 13 s later the stream reported that hop as too slow and offered 0.267 s, still without a late hop. A calibration has no margin above the slowest passes it saw, while that warning adds 10 %.

- **A start includes loading the weights and the self-test**, so later starts are longer than the first passes in M18's table.
- **A self-test made to fail** (one layer's weights 1.3 times as large): the report goes on to its end, with the error of each stem and the kernels of all three attempts at every window, and says that the streams were not run.
- **A tuning that panics** (on CUDA, the choices of 3 s in place of those of 5 s, D164): the kernels are listed, and the engine is tuned again and sound after 5.3 s.
- **No card:** every part says so, and the report is complete within a second.
- **In the app**, Vulkan took the card's new tuning folder (28 s to tune with the kernels compiled before), and the delay was 49632 frames, reported and measured, with output and input identical. A name in `CUBECL_WGPU_DEFAULT_DEVICE` that fits no card is shown as the reason of the failure.

### Mesa's software driver

`stems-bench --software self-test`, Mesa 26.3.2 (LLVM 22.1.8), i7-14700KF. The times are rough, because up to three ran at once.

| Window | Six stems | Four stems | A pass |
|---|---:|---:|---:|
| 2 s | 9.7e-7 | 1.9e-6 | 2.4 s |
| 3 s | 1.8e-6 | 2.1e-6 | 6 s |
| 5 s | 2.7e-6 | 5.3e-6 | 6 s |
| 7.8 s | fails | fails | |

At 7.8 s the network needs a buffer of 221 MiB, and lavapipe allows 128. It fails with the message for a full card. The RTX 3080 Ti allows 2047. Tuning took 3 to 6 minutes.

### Not measured

- Any AMD, Intel or other Nvidia card. Lavapipe says nothing about the compilers of Mesa's card drivers or about their speed.
- A computer with two graphics cards. The order of choice was tested with made-up lists only.
- The report on other distributions than Debian. The build from a fresh clone, as `docs/gpu-support.md` describes it, was followed on Debian sid with an empty Cargo folder, on a machine that had the listed packages already.

## After the code review (M23)

`develop` before M23 (bc9fa44) against all of M23's changes together. RTX 3080 Ti, i7-14700KF, driver 620.70.10, own PipeWire session with null sinks. The desktop and a language-model server that kept two to three cores busy were running, so the machine was not quiet.

- **Output:** 104 recorded outputs and latencies of all plugins, layouts and rates are bit-identical.
- **Broken samples:** after one NaN, one infinite sample or one of 1e38, every plugin is back to its normal output within the test. Before, both equalizers stayed silent, or at +340 dB.
- **The check of the input** (D169) takes 0.11 µs for 1024 frames on 2 channels and 0.41 µs on 8.

### Signal processing

The timing tests of the crates (`*_timing`), old and new in turn, best of two rounds. Of 65 values above 1 µs, the median is 0.99 of the old one. The limiter alone looked slower, and was timed again, best of 25 rounds each:

| 1024 frames, budget 21 333 µs | Before | After |
|---|---:|---:|
| Limiter idle, 2 channels | 2.90 µs | 3.06 µs |
| Limiter idle, 8 channels | 10.45 µs | 10.99 µs |
| Limiting, 2 channels | 18.2 µs | 17.9 µs |
| Limiting, 8 channels | 27.1 µs | 27.5 µs |
| True peak, 8 channels | 54.8 µs | 52.5 µs |

Idle, it is 5 % slower in every round. Its own code did not change, so the likely cause is another layout of the compiled program. It is 0.003 % of the budget and was left.

### Passes of stem removal

Six stems, 5 s window, medians of two runs each, in turn: CUDA 134.8 and 134.9 ms before, 148.7 and 135.3 after; Vulkan 280 and 284 ms before, 283 and 282 after. A run of 148 ms on CUDA was seen with older builds too ("Bad tunings on CUDA").

### *Calibrate* with a tenth to spare (D171)

In the app, 48 kHz stereo, six stems, defaults.

| | Hop before | Hop calibrated | Delay before | Delay after |
|---|---:|---:|---:|---:|
| CUDA | 250 ms | 200 ms | 603 ms | 513 ms |
| Vulkan, first run | 500 ms | 440 ms | 1034 ms | 921 ms |
| Vulkan, second run | 500 ms | 373 ms | 1034 ms | 807 ms |

In the 10 s after calibrating (CUDA, and Vulkan's second run) the hop was never called too slow. The delay told to PipeWire was the one shown.

### A server that refuses links

A PipeWire server without its link factory, 5 s: before, 1 025 998 lines of log and 374 ticks of processor time; now none of either, and OxiTone tries again when the graph changes (D170).

### Not measured

- Real sound cards, 5.1, Wayland, AMD, Intel and other Nvidia cards, and a real screen reader.
- An output port without a buffer, which could not be provoked live and has no test.
- A real download of a model. Its cancelling, its number and its part file are tested with local data.
- An hour of playing after the changes. M18 to M21 did that, and the engine and its passes are the same.
- Moving the window between screens of different scale (B8).

## After the listening tests

RTX 3080 Ti, driver 620.70.10, with the desktop and an idle language-model server running.

### The 7.8 s window on CUDA (D178)

`stems-bench play`, 40 s of "Let's Go Fishin'" at 48 kHz stereo:

| Model | Window, hop | Median pass | 99th percentile | Shortest hop | Late hops |
|---|---|---:|---:|---:|---:|
| Six stems | 5 s, 0.25 s | 136 ms | 150 ms | 0.215 s | 0 |
| **Six stems** | **7.8 s, 0.4 s** | 217 ms | 234 ms | 0.336 s | 0 |
| Four stems | 5 s, 0.25 s | 116 ms | 126 ms | 0.182 s | 0 |
| **Four stems** | **7.8 s, 0.4 s** | 191 ms | 203 ms | 0.291 s | 0 |

In the app the delay is 853 ms, and the card's memory in use 1662 MiB, against 1532 at 5 s.

### Treble

The app's output against its input, 20 s of the same track, CUDA, six stems, in dB:

| Removed | Window, hop, lookahead | 1–4 kHz | 4–8 kHz | 8–12 kHz | 12–18 kHz |
|---|---|---:|---:|---:|---:|
| Vocals | 5 s, 0.25 s, 0.1 s | −8.2 | −8.0 | −10.9 | −11.0 |
| Vocals | 5 s, 0.25 s, **0.3 s** | −8.1 | −7.9 | −10.8 | −10.9 |
| Vocals | **7.8 s, 0.4 s**, 0.1 s | −8.1 | −7.8 | −10.8 | −10.9 |
| Guitar | 5 s, 0.25 s, 0.1 s | −0.7 | −1.0 | −0.8 | −0.8 |
| Guitar | **7.8 s, 0.4 s**, 0.1 s | −0.7 | −1.0 | −0.9 | −0.9 |
| Guitar | **7.8 s, 2 s**, 0.1 s | −0.4 | −2.0 | −2.4 | −2.6 |

- The user heard a longer lookahead as darker and a hop above 2 s as brighter, on other songs. This track shows neither: the lookahead changes less than 0.15 dB, and the long hop takes more treble away. The levels say nothing about which instrument the treble belonged to, and one track settles nothing.

### "Too slow" with the desktop in use

Twice, after 5 s on CUDA at a hop of 0.25 s and after 22 s on Vulkan at 0.5 s, the view called the hop too slow; one hop was late. Until 100 passes were in, the 99th percentile was the slowest single pass, so one slow pass was enough. It now takes a second one (D179). Whether that would have kept both messages away is not known, because the log does not hold the pass times. Why passes were slow is not known either: it did not happen on the idle desktop.

## Recorder (M24)

Two shared vCPUs of a cloud machine, blocks of 1024 frames, 60 s of tones and noise, release build without LTO.

| Rate, channels | Audio thread, per block | WAV, float | FLAC, 24 bits | MP3, 256 kbit/s | Ogg Vorbis, 256 kbit/s |
|---|---:|---:|---:|---:|---:|
| 48 kHz, 2 | 3 µs of 21 333 | 0.1 % | 1.0 % | 2.2 % | 0.6 % |
| 96 kHz, 2 | 3 µs of 10 667 | 0.1 % | 1.9 % | 2.3 % | 1.0 % |
| 192 kHz, 2 | 3 µs of 5 333 | 0.2 % | 3.8 % | 2.4 % | 1.9 % |
| 48 kHz, 8 | 8 µs of 21 333 | 0.1 % | 2.3 % | 1.9 % (stereo mix) | 1.8 % |

- The formats' columns are the worker's share of one core.
- The time on the audio thread is that of the whole chain with only the recorder in it.
- The ring takes 2 MiB at 48 kHz stereo and 8 MiB at 192 kHz, while a recording runs.

## Visualizer (issue #72)

Two shared vCPUs of a cloud machine, release build with LTO, 48 kHz stereo.

### One frame on the UI thread

`cargo test --release -p oxitone-app visualizer -- --nocapture`: transform of both channels, history and drawing.

| Picture | Time | Share of a frame at 60 Hz |
|---|---:|---:|
| 1180 × 116 pixels | 0.17 ms | 1.0 % |
| 2360 × 232 pixels (a scale of 2) | 0.52 ms | 3.1 % |

Taking in the new audio of a frame is not part of it.

### In the running program

PipeWire 1.0.5, a null sink, 1180 × 780 under Xvfb, where Mesa's llvmpipe draws on the processor. Share of one core over 20 s, music playing:

| | UI thread | llvmpipe, two threads | Audio thread | Frames in 5 s |
|---|---:|---:|---:|---:|
| Graphic EQ, visualizer off | 0 % | 0 % | 0.15 % | 0 |
| Graphic EQ, visualizer on | 38.0 % | 100.8 % | 0.10 % | 255 |
| Compressor (a meter), visualizer off | 23.5 % | 66.9 % | 0.10 % | 307 |
| Compressor (a meter), visualizer on | 27.8 % | 85.8 % | 0.10 % | 307 |
| Nothing plays, visualizer on | 0 % | 0 % | 0 % | 0 |

- Most of it is the window itself, which Slint draws anew in every frame. A page with a meter already did that; with the visualizer on, every page does while audio flows.
- The audio thread's difference is below the resolution of 10 ms.
- Not measured: a graphics card, which takes over what llvmpipe does here.
