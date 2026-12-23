# oxitone-stems

Stem separation with `htdemucs_6s` (six stems) or `htdemucs` (four) on windows of any length, and the engine that runs it on a stream, and the app's stem removal plugin (M17 to M19 and M21 in `docs/plan.md`). It needs Rust 1.92. Without features it builds no engine.

## Which GPUs work
Tested on one card only, an Nvidia RTX 3080 Ti with driver 620.70.10, with CUDA and Vulkan. Nobody has tried any other (D144). The Vulkan engine has nothing made for Nvidia in it, and the self-test refuses an engine that calculates wrongly. [`docs/gpu-support.md`](../../docs/gpu-support.md) says how to report on another card with `stems-bench report`, how to read the report, and what is left to do.

`cards()` lists the cards with a Vulkan driver without loading an engine, and `choose_card` picks a separate one before a built-in one (D167). `stems-bench cards` shows both. `StemHost::check_card` says whether the card is one of the `TESTED` in `src/cards.rs`, and the app warns if not (D174).

## The streaming engine
```rust
// First thing in `main`, before any thread. It only looks at a few paths.
unsafe { prepare_environment(&cache) };

let format = StreamFormat { rate: 48_000, max_block: 2048, pairs: 1 };
let settings = Settings::new(EngineKind::Cuda, Model::SixStems);
let (remover, mut processor) = StemRemover::new(format, settings, engines.loader(), on_event)?;
remover.set_amount(3, 1.0); // vocals, in the order of `STEMS`, whatever the model
processor.process(&mut [&mut left, &mut right]); // on the audio thread
```

- `Model` names the network and knows its stems. The four of `htdemucs` are the first four of `STEMS`, in the same order (D157). An engine is loaded anew when its kind, model or window changes (`EngineSpec`).
- `StemHost` and `StemsPlugin` are what the app uses: one worker and engine for all chains, for any number of channels (D147, D152). `StemRemover` with one stereo pair is what the bench uses.
- `StemRemover` is the control side. `set_settings` checks the settings and returns the `Timing` that follows from them, delay included. `calibrate` finds the shortest hop from the running stream, adds a tenth (D171) and reports it; applying it is up to the caller.
- `StemProcessor` belongs to the audio thread.
- The worker reports through `on_event`, on its own thread: `Loading`, `Settling` (Vulkan only, D140), `Running`, `TooSlow`, `KeepsUp`, `Late`, `Calibrated`, `Released`, `Failed`.
- Burn panics on lost devices and full memory. The worker catches that, so the program has to be built with `panic = "unwind"` (D150).

A tuning belongs to one engine, model and window (D164), and on Vulkan to one card (D167). If an engine fails its self-test or panics as it starts, `Tuning` has it tuned again, at most twice (D165). `stems-bench self-test` starts engines the same way.

The lines of `[patch.crates-io]` are in the workspace's `Cargo.toml`. `vendor` holds the two patched Burn crates, `patches` what was changed in them, and an empty `burn-candle` in place of a backend that is never built (D145).

`stems-bench … play` streams a file, or without `--audio` the self-test's signal, in real time and reports pass times, late hops and the measured delay:

```sh
cargo build --release -p oxitone-stems --features gpu,onnx
target/release/stems-bench --engine vulkan --weights 5c90dfd2.safetensors play --audio track.wav --seconds 60
```

`--software` runs Vulkan on the processor with Mesa's lavapipe, which checks the kernels under a second driver (D168).

### Files made with the official code
- `src/networks/<model>`: the network per window for ONNX Runtime, without weights, from `tools/export_onnx.py`, packed with `gzip -9n`.
- `src/selftest/<model>`: what the self-test expects per window. `stems-bench test-signal` writes its input, `tools/reference.py --audio <folder>` separates it, and `stems-bench signatures` turns the result into these files.

## All of M17's measurements
`tools/build.sh` builds every variant and `tools/measure.sh` runs the measurements. Both keep downloads, caches and results below `target/m17`. `measure.sh` expects the weights, `track.wav`, `vocals.wav` and the Python environment `py` (with `openvino` as well) in `target/m17/data`. The sections below are the single steps.

## Weights
From the model author's repository. Never commit them: their licence is unclear and probably non-commercial.

```sh
curl -LO https://huggingface.co/adefossez/HTDemucs-6s/resolve/3c5ee475be622df764938de97e4281a7b07ffa58/5c90dfd2.safetensors
echo "d2a1745f0744721f6b8ca5bf469b67c651ea5ed1b52998cab033b2158609d411  5c90dfd2.safetensors" | sha256sum -c
curl -LO https://huggingface.co/adefossez/HTDemucs/resolve/cbc8a9b1a87023b7fd74e7b3412e6321c0eab003/955717e8.safetensors
echo "d9fa14133cfcc034a6758923bb3a8ca9f8dfd0b582134643bbf83f72c17576dd  955717e8.safetensors" | sha256sum -c
```

The first is `htdemucs_6s`, the second `htdemucs`. `stems-bench` takes the second with `--model htdemucs`, and the Python tools recognise either.

## Reference environment
```sh
uv venv --python 3.13 py
uv pip install --python py/bin/python onnx onnxruntime soundfile \
  "demucs @ git+https://github.com/adefossez/demucs@829d21890023800713e5dd231c67e43ecc06069b"
```

## Correctness
`reference.py` writes input and stems from the official code for 7.8, 5, 3 and 2 s. `compare` fails above 1e-3. The audio has to be 44.1 kHz stereo. `compare` and `speed` keep Burn's tuning where the `cubecl.toml` in the working directory says; a fresh tuning on CUDA can choose a faulty kernel (see "Four stems" in `docs/performance.md`), so compare with a cache that `self-test` has passed.

```sh
py/bin/python tools/reference.py --weights 5c90dfd2.safetensors --audio track.wav --offset 20 --out ref
cargo build --release -p oxitone-stems --features vulkan,fusion,autotune
target/release/stems-bench --engine vulkan --precision f32 --weights 5c90dfd2.safetensors compare ref/*.safetensors
```

f16 gives NaN on both GPU engines. With `autotune`, Vulkan and CUDA give wrong stems without the patches to `burn-cubecl` (D127, D163). M17's scripts at commit `3366e6e` still build it both ways.

## Speed
One process per window, because the memory figures are the peak of the process.

```sh
for window in 343980 220500 132300 88200; do
  target/release/stems-bench --engine vulkan --precision f32 --weights 5c90dfd2.safetensors speed --window $window --passes 200
done
```

| Engine | Feature | Also needs |
|---|---|---|
| `vulkan` | `vulkan` | the GPU driver |
| `cuda` | `cuda` | the CUDA toolkit: `CUDA_PATH`, and its `lib64` in `LD_LIBRARY_PATH` |
| `ndarray` | `ndarray` | |
| `cpu` | `cpu` | an LLVM bundle, downloaded from GitHub while building |
| `onnx` | `onnx` | `ORT_DYLIB_PATH=…/libonnxruntime.so` |

`fusion` and `autotune` are Burn's own optimisations for its GPU and `cpu` engines. The GPU needs `autotune` to be fast; `fusion` did not help.

## Quality
`stream.py` simulates streaming with the official code (`--shifts` averages shifted passes, `--inside` fades as the Rust engine does), writes `quality.csv`, and with `--clips` what is left after removing each stem. It uses the GPU if PyTorch finds one.

```sh
py/bin/python tools/stream.py --weights 5c90dfd2.safetensors --audio a.wav b.wav c.wav --hops 0.25 0.5 1 --out quality --clips
```
