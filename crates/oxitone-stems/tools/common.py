"""Shared by the reference and export scripts: loads htdemucs_6s or htdemucs from the official code."""
from fractions import Fraction
from pathlib import Path

import torch
from demucs.htdemucs import HTDemucs

SAMPLE_RATE = 44100
SOURCES = ["drums", "bass", "other", "vocals", "guitar", "piano"]


def random_model(seed: int) -> HTDemucs:
    """The 6-stem architecture with random weights."""
    torch.manual_seed(seed)
    model = HTDemucs(
        sources=SOURCES, bottom_channels=0, dconv_mode=3, t_layers=5,
        t_layer_scale=True, t_gelu=True, t_norm_first=True, t_norm_out=True,
        segment=Fraction(39, 5), samplerate=SAMPLE_RATE,
    )
    # The initial layer scales (1e-3, 1e-4) would hide errors in the residual
    # and attention branches from a comparison.
    with torch.no_grad():
        for name, value in model.named_parameters():
            if name.endswith(".scale"):
                value.uniform_(0.1, 0.5)
    return model.eval()


def load(weights: Path) -> HTDemucs:
    from demucs.hf import load_safetensors_model
    return load_safetensors_model(weights).eval()


def save(model: HTDemucs, path: Path):
    """Same layout as upstream's tools/export_hf.py."""
    import json
    from safetensors.torch import save_file

    args, kwargs = model._init_args_kwargs
    encode = lambda v: ({"_type": "fraction", "numerator": v.numerator, "denominator": v.denominator}
                        if isinstance(v, Fraction) else str(v))
    save_file({k: v.contiguous() for k, v in model.state_dict().items()}, path, metadata={
        "klass": "demucs.htdemucs.HTDemucs",
        "args": json.dumps(args, default=encode),
        "kwargs": json.dumps(kwargs, default=encode),
    })
