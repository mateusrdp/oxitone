"""Runs the official code on one window per length and stores input and stems.

Each output holds `mix` [2, n] and `stems` [6 or 4, 2, n] as f32. The windows shorter
than 7.8 s run with use_train_segment=False, so nothing is padded.
"""
import argparse
from pathlib import Path

import soundfile
import torch
from safetensors.torch import save_file

import common

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--weights", type=Path, required=True)
parser.add_argument("--random", type=int, metavar="SEED",
                    help="write random weights to --weights first")
parser.add_argument("--audio", type=Path, required=True, help="44.1 kHz stereo, or a folder with one file per window")
parser.add_argument("--offset", type=float, default=0.0, help="start in seconds")
parser.add_argument("--frames", type=int, nargs="+", default=[343980, 220500, 132300, 88200])
parser.add_argument("--out", type=Path, required=True)
args = parser.parse_args()

if args.random is not None:
    common.save(common.random_model(args.random), args.weights)
model = common.load(args.weights)

args.out.mkdir(parents=True, exist_ok=True)

for frames in args.frames:
    path = args.audio / f"{frames}.wav" if args.audio.is_dir() else args.audio
    audio, rate = soundfile.read(path, dtype="float32", always_2d=True)
    assert rate == common.SAMPLE_RATE and audio.shape[1] == 2, "needs 44.1 kHz stereo"
    start = int(args.offset * rate)
    mix = torch.from_numpy(audio[start:start + frames].T.copy())
    assert mix.shape[1] == frames, "the audio is too short"
    model.use_train_segment = frames == int(model.segment * rate)
    with torch.no_grad():
        stems = model(mix[None])[0]
    save_file({"mix": mix.contiguous(), "stems": stems.contiguous()}, args.out / f"{frames}.safetensors")
    print(frames, "peak per stem", [round(s.abs().max().item(), 4) for s in stems])
