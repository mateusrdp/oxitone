#!/usr/bin/env bash
# Builds stems-bench once per engine and feature set, each from clean, and
# records build time, binary size and linked libraries. Everything, downloaded
# crates and the `cpu` engine's LLVM bundle included, stays below target/m17.
#
#   tools/build.sh            every variant
#   tools/build.sh cuda+both  only the named ones
set -uo pipefail
cd "$(dirname "$0")/.."
out=$PWD/target/m17
mkdir -p "$out/bin" "$out/logs"

declare -A features=(
  [vulkan+both]=vulkan,fusion,autotune [vulkan+fusion]=vulkan,fusion
  [vulkan+autotune]=vulkan,autotune    [vulkan+none]=vulkan
  [vulkan+patched]=vulkan,autotune
  [cuda+both]=cuda,fusion,autotune     [cuda+fusion]=cuda,fusion
  [cuda+autotune]=cuda,autotune        [cuda+none]=cuda
  [onnx]=onnx
  [cpu+both]=cpu,fusion,autotune       [cpu+none]=cpu
)
order=(onnx vulkan+patched vulkan+both cuda+both vulkan+none cuda+none vulkan+fusion cuda+fusion
  vulkan+autotune cuda+autotune cpu+both cpu+none)
[ $# -gt 0 ] && order=("$@")
for variant in "${order[@]}"; do
  [ -n "${features[$variant]:-}" ] || { echo "unknown variant $variant"; exit 2; }
done

# The LLVM bundle always goes to $HOME/.cache/tracel.
export RUSTUP_HOME=${RUSTUP_HOME:-$HOME/.rustup} CARGO_HOME=$out/cargo HOME=$out/home
mkdir -p "$CARGO_HOME" "$HOME"
# cudarc 0.18.2 knows nothing newer than 13.1 and panics on a newer nvcc.
export CUDARC_CUDA_VERSION=13010
cargo fetch --locked || exit 1

# A copy of this crate that uses burn-cubecl without its faulty matmul (D127).
patched_crate() {
  local copy=$out/patched
  rm -rf "$copy"
  mkdir -p "$copy/app"
  cp -r src tests Cargo.toml Cargo.lock "$copy/app/"
  cp -r "$CARGO_HOME"/registry/src/*/burn-cubecl-0.20.1 "$copy/burn-cubecl"
  patch -s -d "$copy/burn-cubecl" -p1 <patches/burn-cubecl-0.20.1-no-double-unit.patch
  printf '\n[patch.crates-io]\nburn-cubecl = { path = "../burn-cubecl" }\n' >>"$copy/app/Cargo.toml"
  echo "$copy/app/Cargo.toml"
}

failed=0
for variant in "${order[@]}"; do
  echo "== $variant"
  dir=$out/build/$variant
  rm -rf "$dir"
  manifest=$PWD/Cargo.toml lock=--locked
  # The patch changes the copy's lock file.
  [[ $variant = *+patched ]] && manifest=$(patched_crate) lock=--offline
  start=$SECONDS
  if cargo build --release $lock --manifest-path "$manifest" --features "${features[$variant]}" --bin stems-bench \
    --target-dir "$dir" 2>&1 | tee "$out/logs/build-$variant.log" | tail -n 3; then
    took=$((SECONDS - start))
    cp "$dir/release/stems-bench" "$out/bin/stems-bench-$variant"
    size=$(stat -c %s "$out/bin/stems-bench-$variant")
    libs=$(ldd "$out/bin/stems-bench-$variant" | awk '{print $1}' | paste -sd' ')
    echo "$variant: ${took} s, $((size / 1000000)) MB, links: $libs" | tee -a "$out/build.txt"
    # The dependencies take gigabytes per variant.
    rm -rf "$dir"
  else
    echo "$variant: FAILED, see $out/logs/build-$variant.log" | tee -a "$out/build.txt"
    failed=1
  fi
done
exit $failed
