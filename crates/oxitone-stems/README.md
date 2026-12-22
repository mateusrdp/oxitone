# oxitone-stems

Stem separation with `htdemucs_6s` on windows of any length, and the engine that runs it on a stream (M17 and M18 in `docs/plan.md`). The app does not use it yet, and it has its own lock file. It needs Rust 1.92.

## Which GPUs work
Tested on one card only, an Nvidia RTX 3080 Ti with driver 620.70.10, with CUDA and Vulkan. The Vulkan engine has nothing made for Nvidia in it and should run on AMD and Intel GPUs, but nobody has tried (D144). The self-test refuses an engine that calculates wrongly. M20 in `docs/plan.md` lists what is left to do and what someone with such a card can do now.

## The streaming engine
```rust
// First thing in `main`, before any thread. It only looks at a few paths.
unsafe { prepare_environment(&cache) };

let settings = Settings::new(EngineKind::Cuda);
let (remover, mut processor) = StemRemover::new(format, settings, engines.loader(), on_event)?;
remover.set_amount(3, 1.0); // vocals, in the order of `STEMS`
processor.process(&mut [&mut left, &mut right]); // on the audio thread
```

- `StemRemover` is the control side. `set_settings` checks the settings and returns the `Timing` that follows from them, delay included. `calibrate` finds the shortest hop from the running stream.
- `StemProcessor` belongs to the audio thread.
- The worker reports through `on_event`, on its own thread: `Loading`, `Settling` (Vulkan only, D140), `Running`, `TooSlow`, `Calibrated`, `Failed`.
- Burn panics on lost devices and full memory. The worker catches that, so the program has to be built with `panic = "unwind"`.

A program that uses the crate needs the lines of `[patch.crates-io]` from this crate's `Cargo.toml` in its own workspace. `vendor` holds the two patched Burn crates, `patches` what was changed in them, and an empty `burn-candle` in place of a backend that is never built (D145).

`stems-bench … play` streams a file in real time and reports pass times, late hops and the measured delay:

```sh
CUDARC_CUDA_VERSION=13010 cargo build --release --features gpu,onnx
target/release/stems-bench --engine vulkan --weights 5c90dfd2.safetensors play --audio track.wav --seconds 60
```

### Files made with the official code
- `src/networks`: the network per window for ONNX Runtime, without weights, from `tools/export_onnx.py`, packed with `gzip -9n`.
- `src/selftest`: what the self-test expects per window. `stems-bench test-signal` writes its input, `tools/reference.py --audio <folder>` separates it, and `stems-bench signatures` turns the result into these files.

## All of M17's measurements
`tools/build.sh` builds every variant and `tools/measure.sh` runs the measurements. Both keep downloads, caches and results below `target/m17`. `measure.sh` expects the weights, `track.wav`, `vocals.wav` and the Python environment `py` (with `openvino` as well) in `target/m17/data`. The sections below are the single steps.

## Weights
From the model author's repository. Never commit them: their licence is unclear and probably non-commercial.

```sh
curl -LO https://huggingface.co/adefossez/HTDemucs-6s/resolve/3c5ee475be622df764938de97e4281a7b07ffa58/5c90dfd2.safetensors
echo "d2a1745f0744721f6b8ca5bf469b67c651ea5ed1b52998cab033b2158609d411  5c90dfd2.safetensors" | sha256sum -c
```

## Reference environment
```sh
uv venv --python 3.13 py
uv pip install --python py/bin/python onnx onnxruntime soundfile \
  "demucs @ git+https://github.com/adefossez/demucs@829d21890023800713e5dd231c67e43ecc06069b"
```

## Correctness
`reference.py` writes input and stems from the official code for 7.8, 5, 3 and 2 s. `compare` fails above 1e-3. The audio has to be 44.1 kHz stereo.

```sh
py/bin/python tools/reference.py --weights 5c90dfd2.safetensors --audio track.wav --offset 20 --out ref
cargo build --release --features vulkan,fusion,autotune
target/release/stems-bench --engine vulkan --precision f32 --weights 5c90dfd2.safetensors compare ref/*.safetensors
```

f16 gives NaN on both GPU engines. Vulkan with `autotune` gives wrong stems without the patch to `burn-cubecl` (D127). M17's scripts at commit `3366e6e` still build it both ways.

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
| `cuda` | `cuda` | the CUDA toolkit: `CUDA_PATH`, and its `lib64` in `LD_LIBRARY_PATH`; `CUDARC_CUDA_VERSION=13010` while building if it is newer than 13.1 |
| `ndarray` | `ndarray` | |
| `cpu` | `cpu` | an LLVM bundle, downloaded from GitHub while building |
| `onnx` | `onnx` | `ORT_DYLIB_PATH=…/libonnxruntime.so` |

`fusion` and `autotune` are Burn's own optimisations for its GPU and `cpu` engines. The GPU needs `autotune` to be fast; `fusion` did not help.

## Quality
`stream.py` simulates streaming with the official code (`--shifts` averages shifted passes, `--inside` fades as the Rust engine does), writes `quality.csv`, and with `--clips` what is left after removing each stem. It uses the GPU if PyTorch finds one.

```sh
py/bin/python tools/stream.py --weights 5c90dfd2.safetensors --audio a.wav b.wav c.wav --hops 0.25 0.5 1 --out quality --clips
```
