# OxiTone

A performance-focused equalizer for PipeWire, written in Rust. It is the first stage of an EasyEffects-style multi-plugin app.

> **Status:** early development (milestones M1 to M6 of [`docs/plan.md`](docs/plan.md)). The output and input pipelines run with both equalizers, profiles, a Slint UI and a tray icon. Packaging polish (M7) is next.

## Features

Done:
- A native Rust biquad engine. It processes channels in parallel with SIMD (runtime CPU detection, no `target-cpu=native`) and is allocation-free on the audio thread.
- A 32-band 1/3-octave graphic EQ with band-interaction compensation, and a parametric EQ with an unlimited number of bands (bell, shelves, pass filters, notch, band pass, all pass).
- Click-free parameter changes through a 10 ms crossfade.
- PipeWire output pipeline: apps → virtual sink "OxiTone Output" → one N-channel `pw_filter` running Graphic EQ → Parametric EQ → the default device. It handles any channel layout the device exposes and follows default-device changes.
- PipeWire input pipeline (off until turned on): the capture device → its own chain → virtual source "OxiTone Input", which becomes the default source so apps record the processed microphone. Neither pipeline ever uses OxiTone's own nodes or a sink monitor as its device, so they cannot feed each other.
- A plugin registry: a new plugin needs only its implementation plus one registration line. Each plugin can be bypassed without clicks.
- Channel groups: settings are linked across all channels by default and can be split by speaker role (front, centre, LFE, surrounds, rears) or into individual channels.
- Profiles per pipeline, stored as versioned JSON, with the built-ins Flat, Music, Movie, Game and Voice. Writes are atomic and debounced.
- Equalizer APO / AutoEQ `ParametricEQ.txt` import and export.
- A Slint UI:
  - Output and Input tabs, each with its own on/off switch, device selector (follow the system default or a fixed device) and profile management (create, rename, duplicate, delete);
  - the plugin list with bypass switches and a channel-group selector that follows the device's layout;
  - graphic EQ sliders, and a parametric band table with Equalizer APO import and export;
  - response curves for each plugin and for the whole chain. The parametric curve is editable: drag a point for frequency and gain, scroll for Q, double-click to add a band, right-click for type and delete, and use the arrow keys (Shift for fine steps) and Page Up/Down to nudge the selected band.
- The UI renders only when something it shows changes, and a curve redraw takes under 1 ms at 1920 px.
- A tray icon: a left click shows or hides the window, and its menu turns each pipeline on or off, picks each pipeline's profile and quits. Closing the window hides it and audio keeps being processed; a hidden window renders nothing.
- One instance per session: launching OxiTone again shows the running one's window.
- Settings: Appearance (follow the desktop, light or dark), and "Start at login", which adds an XDG autostart entry that starts OxiTone hidden in the tray.

Planned (see the plan): packaging polish (M7).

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
sudo apt install build-essential pkg-config libclang-dev libpipewire-0.3-dev libfontconfig-dev
# Rust from rustup, not Debian's rustc; rust-toolchain.toml pins stable.
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
cargo build --release
```

The binary links only PipeWire and fontconfig. X11, Wayland, xkbcommon and OpenGL are loaded at runtime, so a desktop session needs no extra packages. File dialogs use the XDG desktop portal (or zenity).

> Verified so far in an Ubuntu 24.04 container (PipeWire 1.0.5), with the same package names. CI builds on `debian:sid`.

## Running

```sh
./target/release/oxitone          # closing the window hides it; Quit or Ctrl-C removes OxiTone's nodes
./target/release/oxitone --hidden # start with only the tray icon
RUST_LOG=debug ./target/release/oxitone
RUST_LOG=info,oxitone::render=debug ./target/release/oxitone   # logs every rendered frame
```

The tray icon is a StatusNotifierItem. KDE Plasma and most panels show it as is; GNOME needs the [AppIndicator and KStatusNotifierItem Support](https://extensions.gnome.org/extension/615/appindicator-support/) extension (`gnome-shell-extension-appindicator` on Debian). Panels that only support the old X11 tray protocol are not supported. Without a tray, closing the window still hides it: launch OxiTone again to show it, or quit from Settings.

Minimising works as usual (the window stays in the taskbar); only closing hides it to the tray.

Profiles live in `$XDG_CONFIG_HOME/oxitone/profiles/{output,input}/<name>.json` (default `~/.config/oxitone`), and the built-ins are created on first start. `state.json` next to them keeps the active profiles, the selected devices, whether each pipeline is on, the window size and the colour scheme. "Start at login" writes `$XDG_CONFIG_HOME/autostart/io.github.oxitone.OxiTone.desktop`.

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
cargo test --release -p oxitone-app curve_redraw -- --ignored --nocapture
```

Design documents:
- [`docs/architecture.md`](docs/architecture.md): structure, threads, graph handling
- [`docs/decisions.md`](docs/decisions.md): decisions with alternatives and reasons
- [`docs/performance.md`](docs/performance.md): measurements
- [`docs/releasing.md`](docs/releasing.md): release process and the apt repository

## Licence

GPL-3.0-or-later. See [`LICENSE`](LICENSE).
