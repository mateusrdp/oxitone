# oxitone-stems

Stem separation with `htdemucs_6s` on windows of any length. A study (M17 in `docs/plan.md`): the app does not use it, and it has its own lock file. It needs Rust 1.92.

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

f16 gives NaN on both GPU engines. Vulkan with `autotune` gives wrong stems unless `burn-cubecl` is patched (`patches`, D127); `tools/build.sh vulkan+patched` does that in a copy.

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
| `onnx` | `onnx` | `ORT_DYLIB_PATH=…/libonnxruntime.so`, and the models from `tools/export_onnx.py` as `--weights` |

`fusion` and `autotune` are Burn's own optimisations for its GPU and `cpu` engines. The GPU needs `autotune` to be fast; `fusion` did not help.

## Quality
`stream.py` simulates streaming with the official code, writes `quality.csv`, and with `--clips` what is left after removing each stem. It uses the GPU if PyTorch finds one.

```sh
py/bin/python tools/stream.py --weights 5c90dfd2.safetensors --audio a.wav b.wav c.wav --hops 0.25 0.5 1 --out quality --clips
```
