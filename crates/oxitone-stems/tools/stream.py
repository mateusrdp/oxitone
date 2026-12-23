"""Simulates streaming offline with the official code and measures what it loses.

A window of the last W seconds is separated every hop H. Each pass delivers the
H seconds that end L (the lookahead) before the window's end, crossfaded with
the pass before. The result is compared with offline separation at the full
window, per stem (SI-SDR) and for the audio that is left after removing a stem.

The rows with the window `offline` compare offline separation with itself, with
its windows starting 2 s earlier. Streaming cannot be expected to do better.

The lookahead and the hop only decide which part of a pass is used, so one run
per window serves all of them.
"""
import argparse
import csv
import itertools
import math
from pathlib import Path

import soundfile
import torch
from demucs.apply import apply_model

import common

RATE = common.SAMPLE_RATE
CROSSFADE = int(0.05 * RATE)
REMOVED = ["vocals", "guitar", "drums", "piano"]
# A stem this far below the mix is silence, and its SI-SDR says nothing.
SILENT_DB = -40.0


def db(ratio) -> float:
    return 10 * torch.log10(ratio + 1e-20).item()


def si_sdr(estimate, reference) -> float:
    target = reference * (estimate * reference).sum() / (reference.square().sum() + 1e-20)
    return db(target.square().sum() / ((estimate - target).square().sum() + 1e-20))


class Stream:
    """The delivered stems for one hop and lookahead."""

    def __init__(self, hop, lookahead, length, shifts=1, inside=False):
        self.hop, self.lookahead, self.shifts = hop, lookahead, shifts
        # Inside the lookahead, the fade costs no delay; before it, it costs its length.
        self.late = CROSSFADE if inside else 0
        self.stems = torch.zeros(6, 2, length)
        ramp = torch.linspace(0, 1, CROSSFADE)
        self.fade = torch.cat([ramp, torch.ones(hop)])

    def offsets(self):
        """As in the Rust engine: spread over half a second."""
        return [i * (RATE // 2) // self.shifts for i in range(self.shifts)]

    def add(self, stems, window_end):
        end = window_end - self.lookahead + self.late
        start = end - self.hop - CROSSFADE
        if window_end % self.hop or start < 0:
            return
        first = stems.shape[-1] - (window_end - start)
        part = stems[..., first:first + self.hop + CROSSFADE] * self.fade
        self.stems[..., start:start + CROSSFADE] *= 1 - self.fade[:CROSSFADE]
        self.stems[..., start:end] += part


def main():
    seconds = lambda text: int(float(text) * RATE)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--weights", type=Path, required=True)
    parser.add_argument("--audio", type=Path, nargs="+", required=True, help="44.1 kHz stereo")
    parser.add_argument("--start", type=float, default=0.0)
    parser.add_argument("--duration", type=float, default=30.0, help="seconds that are measured")
    parser.add_argument("--windows", type=float, nargs="+", default=[7.8, 5, 3, 2])
    parser.add_argument("--hops", type=seconds, nargs="+", default=[seconds(0.5)],
                        help="passes run at their greatest common divisor")
    parser.add_argument("--lookaheads", type=seconds, nargs="+",
                        default=[seconds(x) for x in (0.25, 0.5, 1)])
    parser.add_argument("--shifts", type=int, nargs="+", default=[1], help="passes to average per hop")
    parser.add_argument("--inside", action="store_true", help="crossfade inside the lookahead")
    parser.add_argument("--clips", action="store_true", help="also write what is left per removed stem")
    parser.add_argument("--device", default="cuda" if torch.cuda.is_available() else "cpu")
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    step = math.gcd(*args.hops)
    assert step > CROSSFADE, "hops must be longer than the crossfade"

    model = common.load(args.weights).to(args.device)
    args.out.mkdir(parents=True, exist_ok=True)
    # Every window has its whole history before the measured part starts.
    lead = int(model.segment * RATE)
    measured = seconds(args.duration)

    with open(args.out / "quality.csv", "w", newline="") as file:
        table = csv.writer(file)
        table.writerow(["track", "window_s", "hop_s", "lookahead_s", "shifts"]
                       + [f"si_sdr_{s}" for s in common.SOURCES]
                       + [f"left_error_db_{s}" for s in REMOVED])
        for path in args.audio:
            audio, rate = soundfile.read(path, dtype="float32", always_2d=True)
            assert rate == RATE and audio.shape[1] == 2, f"{path}: needs 44.1 kHz stereo"
            first = seconds(args.start)
            mix = torch.from_numpy(audio[first:first + lead + measured + 2 * RATE].T.copy())
            stop = lead + measured
            assert mix.shape[1] >= stop + RATE, f"{path}: too short"
            span = slice(lead, stop)

            model.use_train_segment = True
            offline = apply_model(model, mix[None], shifts=0, overlap=0.5, device=args.device)[0].cpu()
            loud = [db(stem[:, span].square().sum() / mix[:, span].square().sum()) > SILENT_DB
                    for stem in offline]
            clips = args.out / path.stem
            if args.clips:
                write_clips(clips / "offline", mix, offline, span)

            def report(label, stems):
                got, want = stems[..., span], offline[..., span]
                quality = [si_sdr(g, w) if l else None for g, w, l in zip(got, want, loud)]
                left = [db((got[i] - want[i]).square().sum() / mix[:, span].square().sum())
                        for i in map(common.SOURCES.index, REMOVED)]
                row = [f"{v:.1f}" if v is not None else "" for v in quality + left]
                table.writerow([path.stem, *label] + row)
                file.flush()
                print(path.stem, *label, *(v or "-" for v in row), flush=True)

            early = torch.nn.functional.pad(mix, (2 * RATE, 0))
            shifted = apply_model(model, early[None], shifts=0, overlap=0.5, device=args.device)[0].cpu()
            report(("offline", "", "", ""), shifted[..., 2 * RATE:])

            for window in args.windows:
                samples = min(seconds(window), lead)
                model.use_train_segment = False
                # The delivered part, its crossfade and the lookahead must fit in the window.
                streams = [Stream(h, l, mix.shape[1], n, args.inside)
                           for h, l, n in itertools.product(args.hops, args.lookaheads, args.shifts)
                           if h + l + CROSSFADE <= samples]
                history = torch.nn.functional.pad(mix, (samples, 0))
                for end in range(step, mix.shape[1] + 1, step):
                    if not any(end % s.hop == 0 for s in streams):
                        continue
                    passes = {}
                    for offset in sorted({o for stream in streams for o in stream.offsets()}):
                        # A shifted window ends in silence.
                        audio = torch.nn.functional.pad(history[:, end + offset:end + samples], (0, offset))
                        with torch.no_grad():
                            stems = model(audio[None].to(args.device))[0].cpu()
                        passes[offset] = torch.nn.functional.pad(stems, (offset, 0))[..., :samples]
                    for stream in streams:
                        stream.add(sum(passes[o] for o in stream.offsets()) / stream.shifts, end)

                for stream in streams:
                    hop, lookahead = stream.hop / RATE, stream.lookahead / RATE
                    report((window, hop, lookahead, stream.shifts), stream.stems)
                    if args.clips:
                        write_clips(clips / f"w{window:g}_h{hop:g}_l{lookahead:g}_s{stream.shifts}", mix, stream.stems, span)


def write_clips(folder, mix, stems, span):
    folder.mkdir(parents=True, exist_ok=True)
    soundfile.write(folder / "original.flac", mix[:, span].T.numpy(), RATE)
    for name in REMOVED:
        left = mix - stems[common.SOURCES.index(name)]
        soundfile.write(folder / f"no_{name}.flac", left[:, span].T.clamp(-1, 1).numpy(), RATE)


main()
