"""Exports the network of htdemucs_6s or htdemucs, without the transforms and without its
weights, for one window length per file.

Inputs `spectrum` [1, 4, 2048, frames] and `wave` [1, 2, samples]; outputs
`stem_spectra` [1, 4 * stems, 2048, frames] and `stem_waves` [1, 2 * stems, samples].

The weights cannot be shipped, so every tensor of the graph that comes from them
is marked as external data in a file called `weights`. That file is the data
section of the author's safetensors file with each f16 value as an f32, so a
tensor's place in it is twice its place in the original.
"""

import argparse
import json
import math
import struct
import types
from pathlib import Path

import numpy
import onnx
import torch

import common

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--weights", type=Path, required=True)
parser.add_argument("--frames", type=int, nargs="+", default=[343980, 220500, 132300, 88200])
parser.add_argument("--with-weights", action="store_true",
                    help="keep them in the file, for tools/openvino_speed.py; never commit it")
parser.add_argument("--out", type=Path, required=True)
args = parser.parse_args()


class Network(torch.nn.Module):
    """The official forward pass, with the transforms swapped for plain inputs and outputs."""

    def __init__(self, model):
        super().__init__()
        self.model = model
        model.use_train_segment = False
        # forward() adds its two branches at the end; the spectrum is taken
        # here instead, and a zero in its place leaves the waveforms alone.
        model._spec = types.MethodType(lambda _, mix: self.spectrum, model)
        model._magnitude = types.MethodType(lambda _, z: z, model)
        model._mask = types.MethodType(self._keep, model)
        model._ispec = types.MethodType(lambda _, z, length: 0.0, model)

    def _keep(self, _, z, stems):
        self.stems = stems
        return stems

    def forward(self, spectrum, wave):
        self.spectrum = spectrum
        waves = self.model(wave)
        return self.stems.flatten(1, 2), waves.flatten(1, 2)


def tensors(path):
    """Name to place, length and shape in the safetensors file's data section."""
    data = path.read_bytes()
    size = struct.unpack("<Q", data[:8])[0]
    header = json.loads(data[8:8 + size])
    header.pop("__metadata__", None)
    assert {entry["dtype"] for entry in header.values()} == {"F16"}
    return header, data[8 + size:]


def without_weights(model, header, data):
    """Points the weights in the graph to the external file. Returns what is left."""
    left = 0
    for tensor in model.graph.initializer:
        entry = header.get(tensor.name.removeprefix("model."))
        if entry is None:
            left += tensor.ByteSize()
            continue
        begin, end = entry["data_offsets"]
        assert list(tensor.dims) == entry["shape"], tensor.name
        stored = numpy.frombuffer(data[begin:end], "<f2").astype("<f4")
        assert (onnx.numpy_helper.to_array(tensor).ravel() == stored).all(), tensor.name
        tensor.ClearField("raw_data")
        tensor.ClearField("float_data")
        tensor.data_location = onnx.TensorProto.EXTERNAL
        for key, value in (("location", "weights"), ("offset", 2 * begin), ("length", 2 * (end - begin))):
            tensor.external_data.add(key=key, value=str(value))
    return left


# The fast path of the attention layers has no ONNX equivalent.
torch.backends.mha.set_fastpath_enabled(False)
network = Network(common.load(args.weights)).eval()
header, data = tensors(args.weights)
args.out.mkdir(parents=True, exist_ok=True)
for samples in args.frames:
    inputs = (torch.randn(1, 4, 2048, math.ceil(samples / 1024)), torch.randn(1, 2, samples))
    path = args.out / f"{samples}.onnx"
    with torch.no_grad():
        # Folding would mix the weights into new tensors.
        torch.onnx.export(
            network, inputs, str(path), dynamo=False, opset_version=17, do_constant_folding=False,
            input_names=["spectrum", "wave"], output_names=["stem_spectra", "stem_waves"],
        )
    model = onnx.load(path)
    left = 0 if args.with_weights else without_weights(model, header, data)
    # Traces of the author's machine, of no use here.
    for node in model.graph.node:
        node.ClearField("doc_string")
    onnx.save(model, path)
    print(path, path.stat().st_size, "bytes, of which other tensors", left)
