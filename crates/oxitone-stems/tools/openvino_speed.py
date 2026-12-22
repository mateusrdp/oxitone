"""Times the exported network on OpenVINO's CPU plugin, without the transforms."""
import argparse
import math
import time
from pathlib import Path

import numpy
import openvino

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--models", type=Path, required=True, help="folder written by export_onnx.py")
parser.add_argument("--frames", type=int, nargs="+", default=[343980, 220500, 132300, 88200])
parser.add_argument("--passes", type=int, default=100)
args = parser.parse_args()

core = openvino.Core()
print("OpenVINO", openvino.__version__, core.get_property("CPU", "FULL_DEVICE_NAME"))
noise = numpy.random.default_rng(1)
for samples in args.frames:
    model = core.compile_model(args.models / f"{samples}.onnx", "CPU", {
        "PERFORMANCE_HINT": "LATENCY", "INFERENCE_PRECISION_HINT": "f32",
    })
    request = model.create_infer_request()
    inputs = {
        "spectrum": noise.standard_normal((1, 4, 2048, math.ceil(samples / 1024)), numpy.float32),
        "wave": noise.standard_normal((1, 2, samples), numpy.float32),
    }
    times = []
    for _ in range(args.passes + 3):
        start = time.perf_counter()
        request.infer(inputs)
        times.append((time.perf_counter() - start) * 1e3)
    times = sorted(times[3:])
    p99 = times[max(math.ceil(len(times) * 0.99), 1) - 1]
    print(f"OpenVINO f32 window {samples / 44100:.1f} s, {args.passes} passes: "
          f"best {times[0]:.1f} ms, median {times[math.ceil(len(times) / 2) - 1]:.1f} ms, p99 {p99:.1f} ms")
