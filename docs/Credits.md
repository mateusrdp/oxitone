# Credits

OxiTone is under the [GPL-3.0-or-later](../LICENSE). This page names the work of others in it, and the licence of each. The packages carry the full notices: `COPYING.rnnoise`, `COPYING.onnxruntime`, `NOTICES.onnxruntime`, and `NOTICES.rust` for all Rust libraries that are linked in, including those that the ones below bring along.

## Code that was included, changed or followed

| Project | What OxiTone has of it | Where | Licence |
|---|---|---|---|
| [RNNoise](https://gitlab.xiph.org/xiph/rnnoise) 0.2, Jean-Marc Valin and others | Its source and its model, unchanged, for noise reduction | `crates/oxitone-rnnoise-sys/rnnoise` | BSD-3-Clause |
| [Burn](https://github.com/tracel-ai/burn), Tracel | A copy of `burn-cubecl` 0.20.1 without two families of faulty kernels, and with a tuning for each network | `crates/oxitone-stems/vendor/burn-cubecl`, changes in `crates/oxitone-stems/patches` | MIT OR Apache-2.0 |
| [CubeCL](https://github.com/tracel-ai/cubecl), Tracel | A copy of `cubecl-wgpu` 0.9.0 that keeps compiled kernels | `crates/oxitone-stems/vendor/cubecl-wgpu`, changes in `crates/oxitone-stems/patches` | MIT OR Apache-2.0 |
| [Demucs](https://github.com/adefossez/demucs), Alexandre Défossez and Meta | The networks for ONNX Runtime were exported from its program, without weights, and the values that the self-test expects were calculated with it | `crates/oxitone-stems/src/networks`, `crates/oxitone-stems/src/selftest` | MIT |
| [EasyEffects](https://github.com/wwmm/easyeffects) | The import of Equalizer APO files follows its `equalizer_apo.cpp`, conversion values included | `crates/oxitone-core/src/apo.rs` | GPL-3.0-or-later |
| [ONNX Runtime](https://github.com/microsoft/onnxruntime), Microsoft | The library itself, unchanged, in the packages only | `/usr/lib/oxitone` | MIT |

## The models for stem removal

`htdemucs_6s` and `htdemucs` are by Alexandre Défossez and his co-authors: Simon Rouard, Francisco Massa and Alexandre Défossez, *Hybrid Transformers for Music Source Separation*, 2023. They are not part of OxiTone. It downloads them on request from the author's pages, [HTDemucs-6s](https://huggingface.co/adefossez/HTDemucs-6s) and [HTDemucs](https://huggingface.co/adefossez/HTDemucs). Their licence is unclear and probably does not allow commercial use.

## Formats, formulas and methods

- [Equalizer APO](https://sourceforge.net/projects/equalizerapo/) and [AutoEQ](https://github.com/jaakkopasanen/AutoEq): the file format for importing and exporting the parametric EQ.
- Robert Bristow-Johnson, *Audio EQ Cookbook*: the equalizer's filters.
- Vesa Välimäki and Juho Liski, *Accurate Cascade Graphic Equalizer*, 2017: how the graphic EQ makes up for neighbouring bands.
- ITU-R BS.1770: how loudness is measured.
- EBU Tech 3306 (RF64): WAV files beyond 4 GiB.
- ITU-R BS.775: mixing surround down to stereo.
- Paul Kellet's filter for pink noise.

## Libraries

Every library that OxiTone's own manifests name. `packaging/notices.py check` compares this table with them in CI.

| Library | For | Licence |
|---|---|---|
| `burn`, `burn-cubecl`, `burn-ndarray` | Running the network on the graphics card, and on the processor for comparison | MIT OR Apache-2.0 |
| `cc` | Building RNNoise | MIT OR Apache-2.0 |
| `clap` | The options of `stems-bench` | MIT OR Apache-2.0 |
| `criterion` | Benchmarks | Apache-2.0 OR MIT |
| `cubecl` | The settings of Burn's graphics card engines | MIT OR Apache-2.0 |
| `demucs-core` | HTDemucs in Rust, from [demucs-rs](https://github.com/nikhilunni/demucs-rs) by Nikhil Unni | Apache-2.0 |
| `directories` | Finding the folders for settings, data and caches | MIT OR Apache-2.0 |
| `ebur128` | Loudness, for auto gain | MIT |
| `env_logger`, `log` | The log | MIT OR Apache-2.0 |
| `flac-codec` | Writing FLAC files | MIT/Apache-2.0 |
| `flate2` | Unpacking the networks for ONNX Runtime | MIT OR Apache-2.0 |
| `half` | 16-bit numbers in the models | MIT OR Apache-2.0 |
| `libc` | System calls | MIT OR Apache-2.0 |
| `libspa`, `libspa-sys`, `pipewire`, `pipewire-sys` | PipeWire | MIT |
| `mp3lame-encoder` | Writing MP3 files, with [LAME](https://lame.sourceforge.io), which it compiles in | LGPL-3.0 |
| `multiversion` | Choosing the fastest code for the processor | MIT OR Apache-2.0 |
| `ort` | Calling ONNX Runtime | MIT OR Apache-2.0 |
| `realfft` | The visualizer's spectrum | MIT |
| `rfd` | File dialogs | MIT |
| `rtrb` | Passing data to and from the audio thread | MIT OR Apache-2.0 |
| `rubato` | Resampling | MIT OR Apache-2.0 |
| `safetensors` | Reading the models | Apache-2.0 |
| `serde`, `serde_json` | Profiles and settings as files | MIT OR Apache-2.0 |
| `sha2` | Checking a downloaded model | MIT OR Apache-2.0 |
| `slint`, `slint-build` | The interface. OxiTone uses it under the GPL | GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0 |
| `tempfile` | Tests | MIT OR Apache-2.0 |
| `thiserror` | Error messages | MIT OR Apache-2.0 |
| `tiny-skia` | Drawing the curves | BSD-3-Clause |
| `ureq` | Downloading a model | MIT OR Apache-2.0 |
| `vorbis_rs` | Writing Ogg Vorbis files, with [libvorbis](https://xiph.org/vorbis) and the aoTuV and Lancer changes, which it compiles in | BSD-3-Clause |
| `wgpu` | Listing the graphics cards | MIT OR Apache-2.0 |
| `zbus` | One instance per session, and noticing the tray | MIT |
