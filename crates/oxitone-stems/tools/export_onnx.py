"""Exports the network of htdemucs_6s, without the transforms, for one window length.

Inputs `spectrum` [1, 4, 2048, frames] and `wave` [1, 2, samples]; outputs
`stem_spectra` [1, 24, 2048, frames] and `stem_waves` [1, 12, samples].
"""
import argparse
import math
import types
from pathlib import Path

import torch

import common

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--weights", type=Path, required=True)
parser.add_argument("--frames", type=int, nargs="+", default=[343980, 220500, 132300, 88200])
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


# The fast path of the attention layers has no ONNX equivalent.
torch.backends.mha.set_fastpath_enabled(False)
network = Network(common.load(args.weights)).eval()
args.out.mkdir(parents=True, exist_ok=True)
for samples in args.frames:
    inputs = (torch.randn(1, 4, 2048, math.ceil(samples / 1024)), torch.randn(1, 2, samples))
    path = args.out / f"{samples}.onnx"
    with torch.no_grad():
        torch.onnx.export(
            network, inputs, str(path), dynamo=False, opset_version=17,
            input_names=["spectrum", "wave"], output_names=["stem_spectra", "stem_waves"],
        )
    print(path, path.stat().st_size)
