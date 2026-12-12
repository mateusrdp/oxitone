# OxiTone

A performance-focused equalizer for PipeWire, written in Rust. It is the first stage of an EasyEffects-style multi-plugin app.

> **Status:** early development (milestones M1 to M3 of [`docs/plan.md`](docs/plan.md)). The output pipeline runs headless with both equalizers and profiles. There is no UI yet.

## Features

Done:
- A native Rust biquad engine. It processes channels in parallel with SIMD (runtime CPU detection, no `target-cpu=native`) and is allocation-free on the audio thread.
- A 32-band 1/3-octave graphic EQ with band-interaction compensation, and a parametric EQ with an unlimited number of bands (bell, shelves, pass filters, notch, band pass, all pass).
- Click-free parameter changes through a 10 ms crossfade.
- PipeWire output pipeline: apps → virtual sink "OxiTone Output" → one N-channel `pw_filter` running Graphic EQ → Parametric EQ → the default device. It handles any channel layout the device exposes and follows default-device changes.
- A plugin registry: a new plugin needs only its implementation plus one registration line. Each plugin can be bypassed without clicks.
- Channel groups: settings are linked across all channels by default and can be split by speaker role (front, centre, LFE, surrounds, rears) or into individual channels.
- Profiles per pipeline, stored as versioned JSON, with the built-ins Flat, Music, Movie, Game and Voice. Writes are atomic and debounced.
- Equalizer APO / AutoEQ `ParametricEQ.txt` import and export.

Planned (see the plan): a Slint UI with editable response curves, a tray icon, single-instance handling, autostart and the input pipeline.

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

Profiles live in `$XDG_CONFIG_HOME/oxitone/profiles/{output,input}/<name>.json` (default `~/.config/oxitone`), and the built-ins are created on first start. The active output profile is set in `state.json`:

```json
{ "version": 1, "output": { "active_profile": "Music" } }
```

Until the UI arrives, `kill -USR1 $(pidof oxitone)` re-reads `state.json` and the active profile and applies it to the running pipeline, with a crossfade.

Inspect the graph with `pw-link -l`, `pw-dump` or `wpctl status`.

## Development

Work happens in feature branches off `develop`, merged into `develop` by PR once CI passes. At milestones, `develop` is merged into `main`, and releases are built from `main` (see [`docs/releasing.md`](docs/releasing.md)).

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo bench -p oxitone-dsp --bench dsp
cargo test --release -p oxitone-dsp --test quantum_timing -- --nocapture
cargo test --release -p oxitone-core --test chain -- --ignored --nocapture
```

Design documents:
- [`docs/architecture.md`](docs/architecture.md): structure, threads, graph handling
- [`docs/decisions.md`](docs/decisions.md): decisions with alternatives and reasons
- [`docs/performance.md`](docs/performance.md): measurements
- [`docs/releasing.md`](docs/releasing.md): release process and the apt repository

## Licence

GPL-3.0-or-later. See [`LICENSE`](LICENSE).
