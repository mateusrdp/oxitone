# OxiTone

A performance-focused equalizer for PipeWire, written in Rust. It is the first stage of an EasyEffects-style multi-plugin app.

> **Status:** early development (milestones M1 and M2 of [`docs/plan.md`](docs/plan.md)). The DSP core is complete and benchmarked. The output pipeline runs headless and passes audio through a flat chain. There is no UI yet.

## Features

Done:
- A native Rust biquad engine. It processes channels in parallel with SIMD (runtime CPU detection, no `target-cpu=native`) and is allocation-free on the audio thread.
- A 32-band 1/3-octave graphic EQ with band-interaction compensation, and a parametric EQ with an unlimited number of bands (bell, shelves, pass filters, notch, band pass, all pass).
- Click-free parameter changes through a 10 ms crossfade.
- PipeWire output pipeline: apps → virtual sink "OxiTone Output" → one N-channel `pw_filter` → the default device. It handles any channel layout the device exposes and follows default-device changes.

Planned (see the plan): profiles, a Slint UI with editable response curves, a tray icon, single-instance handling, autostart and the input pipeline.

## Installing on Debian sid

Releases are published in an apt repository (amd64):

```sh
sudo install -d -m 0755 /etc/apt/keyrings
sudo curl -fsSLo /etc/apt/keyrings/oxitone-archive-keyring.gpg \
    https://mateusrdp.github.io/oxitone/oxitone-archive-keyring.gpg
sudo tee /etc/apt/sources.list.d/oxitone.sources > /dev/null <<'SOURCES'
Types: deb
URIs: https://mateusrdp.github.io/oxitone
Suites: sid
Components: main
Signed-By: /etc/apt/keyrings/oxitone-archive-keyring.gpg
SOURCES
sudo apt update
sudo apt install oxitone
```

Updates then arrive with `apt upgrade`. Each package is also attached to its [GitHub release](https://github.com/mateusrdp/oxitone/releases).

## Building on Debian testing/sid

```sh
sudo apt install build-essential pkg-config libclang-dev libpipewire-0.3-dev
# Rust from rustup, not Debian's rustc; rust-toolchain.toml pins stable.
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
cargo build --release
```

The UI milestones will also need `libfontconfig-dev`, `libxkbcommon-dev` and possibly `libdbus-1-dev`.

> Verified so far in an Ubuntu 24.04 container (PipeWire 1.0.5), with the same package names. CI builds on `debian:sid`.

## Running

```sh
./target/release/oxitone          # Ctrl-C removes OxiTone's nodes and restores the default device
RUST_LOG=debug ./target/release/oxitone
```

Inspect the graph with `pw-link -l`, `pw-dump` or `wpctl status`.

## Development

Work happens in feature branches off `develop`, merged into `develop` by PR once CI passes. At milestones, `develop` is merged into `main`, and releases are built from `main` (see [`docs/releasing.md`](docs/releasing.md)).

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo bench -p oxitone-dsp --bench dsp
cargo test --release -p oxitone-dsp --test quantum_timing -- --nocapture
```

Design documents:
- [`docs/architecture.md`](docs/architecture.md): structure, threads, graph handling
- [`docs/decisions.md`](docs/decisions.md): decisions with alternatives and reasons
- [`docs/performance.md`](docs/performance.md): measurements
- [`docs/releasing.md`](docs/releasing.md): release process and the apt repository

## Licence

GPL-3.0-or-later. See [`LICENSE`](LICENSE).
