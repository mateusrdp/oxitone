#!/usr/bin/env bash
# Runs the M17 measurements with the binaries from build.sh. Installs and
# downloads nothing; writes only below target/m17, driver caches included.
#
#   tools/measure.sh info|prepare|compare|gpu|cpu|openvino ...
#
# M17_DATA (target/m17/data) holds the weights, track.wav, vocals.wav and the Python
# environment `py`.
set -uo pipefail
cd "$(dirname "$0")/.."
crate=$PWD
out=$crate/target/m17
data=${M17_DATA:-$out/data}
weights=$data/5c90dfd2.safetensors
python=$data/py/bin/python
passes=${PASSES:-200}
windows=(343980 220500 132300 88200)
mkdir -p "$out/runs" "$out/ref-all"

export CUDA_PATH=${CUDA_PATH:-/usr/local/cuda-13.5}
export LD_LIBRARY_PATH=$CUDA_PATH/lib64${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}
export CUBECL_WGPU_DEFAULT_DEVICE='DiscreteGpu(0)'
export PYTHONDONTWRITEBYTECODE=1

log() { tee -a "$out/results.txt"; }

# bench <variant> <run directory> <stems-bench arguments...>
# Kernel and autotune caches follow the working directory, the driver's caches
# follow the variables, so a new directory is a cold start.
bench() {
  local binary=$out/bin/stems-bench-$1 dir=$2
  shift 2
  [ -x "$binary" ] || { echo "missing $binary, run tools/build.sh"; return 1; }
  mkdir -p "$dir/driver"
  printf '[autotune]\ncache = "local"\n[compilation]\ncache = "local"\n' >"$dir/cubecl.toml"
  (cd "$dir" && __GL_SHADER_DISK_CACHE_PATH=$dir/driver CUDA_CACHE_PATH=$dir/driver \
    timeout 1800 "$binary" "$@" 2>&1)
  local status=$?
  [ $status -eq 0 ] || echo "exit status $status"
  return $status
}

find_ort() {
  ORT_DYLIB_PATH=$(find "$data/py/lib" -name 'libonnxruntime.so.*' 2>/dev/null | head -n 1)
  export ORT_DYLIB_PATH
  [ -n "$ORT_DYLIB_PATH" ] || { echo "no libonnxruntime in $data/py"; return 1; }
}

info() {
  {
    date -Is
    git rev-parse --short HEAD
    nvidia-smi --query-gpu=name,driver_version,memory.total,memory.used,utilization.gpu --format=csv,noheader
    lscpu | grep 'Model name'
    echo "no_turbo $(cat /sys/devices/system/cpu/intel_pstate/no_turbo 2>/dev/null)," \
      "governor $(cat /sys/devices/system/cpu/cpu0/cpufreq/scaling_governor)," \
      "load $(cut -d' ' -f1-3 /proc/loadavg)"
  } | log
}

prepare() {
  echo "d2a1745f0744721f6b8ca5bf469b67c651ea5ed1b52998cab033b2158609d411  $weights" | sha256sum -c || return 1
  # Two tracks: the first has next to no vocals.
  local track
  for track in track:20 vocals:60; do
    local offset=${track#*:}
    track=${track%:*}
    "$python" tools/reference.py --weights "$weights" --audio "$data/$track.wav" --offset "$offset" --out "$out/ref-$track" || return 1
    for file in "$out/ref-$track"/*.safetensors; do
      ln -sf "$file" "$out/ref-all/$(basename "$file" .safetensors)-$track.safetensors"
    done
  done
  "$python" tools/export_onnx.py --weights "$weights" --out "$out/onnx"
}

# compare_one <variant> <precision> <weights>
compare_one() {
  echo "== compare $1 $2" | log
  bench "$1" "$out/runs/compare-$1-$2" --engine "${1%%+*}" --precision "$2" --weights "$3" \
    compare "$out"/ref-all/*.safetensors | log
}

compare() {
  local variant
  for variant in vulkan+none vulkan+patched vulkan+autotune cuda+none cuda+autotune; do
    compare_one "$variant" f32 "$weights"
  done
  for variant in vulkan+none cuda+none; do
    compare_one "$variant" f16 "$weights"
  done
  find_ort && compare_one onnx f32 "$out/onnx"
}

# One cold run, then the timed one with filled caches.
gpu() {
  local variant window dir n
  for variant in vulkan+patched cuda+autotune; do
    for window in "${windows[@]}"; do
      dir=$out/runs/speed-$variant-$window
      rm -rf "$dir"
      echo "== $variant $window, card before: $(nvidia-smi \
        --query-gpu=memory.used,utilization.gpu --format=csv,noheader)" | log
      for n in 1 "$passes"; do
        bench "$variant" "$dir" --engine "${variant%%+*}" --weights "$weights" \
          speed --window "$window" --passes "$n" | log || break
      done
    done
  done
}

cpu() {
  local window threads
  find_ort || return 1
  for window in "${windows[@]}"; do
    for threads in $(nproc) 20 8; do
      echo -n "$threads threads: " | log
      bench onnx "$out/runs/onnx" --engine onnx --threads "$threads" --weights "$out/onnx" \
        speed --window "$window" --passes "$passes" | log
    done
  done
  # More than 100 s for the shortest window on a 20-core desktop.
  bench cpu+none "$out/runs/speed-cpu" --engine cpu --weights "$weights" \
    speed --window 88200 --passes 1 | log
}

openvino() {
  "$python" tools/openvino_speed.py --models "$out/onnx" --passes "$passes" 2>&1 | log
}

[ $# -gt 0 ] || { sed -n '2,8p' "$0"; exit 2; }
for task in "$@"; do
  case $task in
    info | prepare | compare | gpu | cpu | openvino) "$task" || echo "$task: did not finish cleanly" ;;
    *) echo "unknown task $task"; exit 2 ;;
  esac
done
