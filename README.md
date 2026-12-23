# OxiTone

A performance-focused equalizer for PipeWire, written in Rust. It is the first stage of an EasyEffects-style multi-plugin app.

> **Status:** the first stage is complete (milestones M1 to M7 of [`docs/plan.md`](docs/plan.md)): output and input pipelines with both equalizers, profiles, a Slint UI, a tray icon, and packages for Debian, Fedora and other distributions (AppImage). It has been verified against virtual devices; testing on real hardware and desktops is still open.

| Output, light | Input, dark |
|---|---|
| ![The parametric equalizer on the output, light scheme](docs/screenshots/output-light.png) | ![The input pipeline, dark scheme](docs/screenshots/input-dark.png) |
| ![The parametric equalizer on the output, dark scheme](docs/screenshots/output-dark.png) | ![The input pipeline, light scheme](docs/screenshots/input-light.png) |

## Features

Done:
- A native Rust biquad engine. It processes channels in parallel with SIMD (runtime CPU detection, no `target-cpu=native`) and is allocation-free on the audio thread.
- A 32-band 1/3-octave graphic EQ with band-interaction compensation, and a parametric EQ with an unlimited number of bands (bell, shelves, pass filters, notch, band pass, all pass).
- Click-free parameter changes through a 10 ms crossfade.
- PipeWire output pipeline: apps → virtual sink "OxiTone Output" → one N-channel `pw_filter` running Graphic EQ → Parametric EQ → the active device. It handles any channel layout the device exposes and follows device changes, hotplug and unplugged jacks.
- PipeWire input pipeline (off until turned on): the capture device → its own chain → virtual source "OxiTone Input", which becomes the default source so apps record the processed microphone. Neither pipeline ever uses OxiTone's own nodes or a sink monitor as its device, so they cannot feed each other.
- Stem removal for playing along: takes vocals, drums, bass, guitar, piano or the rest out of what is playing, with the neural network HTDemucs on the graphics card (Vulkan or CUDA) or the CPU. It delays the audio by half a second to two seconds, is off until turned on, and downloads its model (six stems, 55 MB, or four, 84 MB; licence unclear and probably non-commercial) on a click. Tested on one Nvidia card only; AMD and Intel cards are untested.
- Noise reduction for the microphone with RNNoise 0.2, built in and off until turned on.
- A plugin registry: a new plugin needs only its implementation plus one registration line. Each plugin can be bypassed without clicks, and the plugins can be dragged into any order (saved per profile, switched without clicks).
- Channel groups: settings are linked across all channels by default and can be split by speaker role (front, centre, LFE, surrounds, rears) or into individual channels.
- Profiles per pipeline, stored as versioned JSON, with the built-ins Flat, Music, Movie, Game and Voice, and Microphone on the input. Each built-in has the same curve for the graphic and the parametric EQ and is level-matched, so it changes the tone but not the loudness; the graphic EQ runs by default and the parametric EQ is bypassed. The output built-ins other than Flat also run the limiter, Movie also runs auto gain, and Movie and Voice the compressor. Microphone runs noise reduction, the noise gate, auto gain, the compressor and the limiter, so a voice comes out at a steady level. Writes are atomic and debounced.
- Volume: while the output pipeline is on, OxiTone Output's volume is the master. It starts at the device's volume and sounds the same as the device at that volume without processing, and the device's own volume is not changed (it is cancelled, not written).
- Equalizer APO / AutoEQ `ParametricEQ.txt` import and export.
- A Slint UI:
  - Output and Input tabs, each with its own on/off switch, device selector (follow the active device, follow the system default, or a fixed device) and profile management (create, rename, duplicate, delete);
  - the plugin list with bypass switches, drag-to-reorder and an option to hide disabled plugins, and a channel-group selector that follows the device's layout;
  - graphic EQ sliders, and a parametric band table with Equalizer APO import and export. Gain and Q each have a knob next to their field: drag up or scroll up to raise the value, and pinch in to raise Q (out to lower it). Pinching on the curve also changes Q;
  - response curves for each plugin and for the whole chain. The parametric curve is editable: drag a point for frequency and gain, scroll or pinch for Q, double-click to add a band, right-click for type and delete, and use the arrow keys (Shift for fine steps) and Page Up/Down to nudge the selected band. The keys work wherever you last used the view, apart from inside a text field;
  - undo and redo of every profile change (EQ edits, bypass, plugin order, channel grouping) per pipeline, with the toolbar buttons, Ctrl+Z, and Ctrl+Shift+Z or Ctrl+Y. A drag, scroll or pinch undoes as one step.
- The UI renders only when something it shows changes, and a curve redraw takes under 1 ms at 1920 px.
- A tray icon: a left click shows or hides the window, and its menu turns each pipeline on or off, picks each pipeline's profile and quits. Closing the window hides it and audio keeps being processed; a hidden window renders nothing.
- One instance per session: launching OxiTone again shows the running one's window.
- Settings: Appearance (follow the desktop, light or dark), "Start minimised to tray", which makes every launch start with only the tray icon, and "Start at login", which adds an XDG autostart entry that starts OxiTone hidden in the tray. A caption next to "Quit OxiTone" shows the version and links to the manual.

- Packages: a `.deb` and an apt repository for Debian sid, an `.rpm` and a dnf repository for Fedora, and an AppImage for other distributions, with a desktop entry, icons and AppStream metadata so the app appears in launchers and software centres.

Next: the EasyEffects-style plugin set beyond the two equalizers.

The [manual](docs/manual.md) explains how to use each feature.

## Installing

All packages are amd64/x86_64, need PipeWire with WirePlumber, and are attached to each [GitHub release](https://github.com/mateusrdp/oxitone/releases). The apt and dnf repositories are signed with the same key and get final releases only.

### Debian sid (apt)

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

Updates then arrive with `apt upgrade`. A downloaded package installs with `sudo apt install ./oxitone_*.deb`.

### Fedora (dnf)

```sh
sudo curl -fsSLo /etc/yum.repos.d/oxitone.repo https://mateusrdp.github.io/oxitone/rpm/oxitone.repo
sudo dnf install oxitone
```

dnf asks once to import the repository key; both the packages and the repository metadata are checked against it. Updates arrive with `dnf upgrade`.

### AppImage (other distributions)

Download `OxiTone-<version>-x86_64.AppImage` from the latest release, make it executable and run it:

```sh
chmod +x OxiTone-*-x86_64.AppImage
./OxiTone-*-x86_64.AppImage
```

It needs glibc 2.34 or newer and the system's PipeWire 1.0 or newer: for example RHEL/AlmaLinux/Rocky 9.4+, Ubuntu 24.04+, Debian 13+ and Fedora 40+. It needs no CUDA, Vulkan or ONNX Runtime to be installed. It bundles nothing that has to match the system (PipeWire, graphics drivers, X11 or Wayland), so it uses the system's. "Start at login" starts the AppImage file from where it is, so keep it in one place (for example `~/Applications`). AppImageUpdate and AppImageLauncher can update it in place from the GitHub releases.

## Building

Rust comes from rustup, not the distribution; `rust-toolchain.toml` pins stable.

```sh
# Debian testing/sid
sudo apt install build-essential pkg-config libclang-dev libpipewire-0.3-dev libfontconfig-dev
# Fedora
sudo dnf install gcc make pkgconf-pkg-config clang-devel pipewire-devel fontconfig-devel

curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
cargo build --release
```

`packaging/install-build-deps.sh` installs the same packages (and, with `deb` or `appimage`, the packaging tools) on either; these lists were verified in `debian:sid` and `fedora:latest` containers. The binary links only PipeWire and fontconfig. X11, Wayland, xkbcommon and OpenGL/EGL are loaded at run time, and the packages depend on them. File dialogs use the XDG desktop portal (or zenity).

The packages are built by scripts in `packaging/` (see [`docs/releasing.md`](docs/releasing.md)):

```sh
packaging/build-deb.sh        # dist/oxitone_*.deb       (cargo install cargo-deb)
packaging/build-rpm.sh        # dist/oxitone-*.rpm       (cargo install cargo-generate-rpm)
packaging/build-appimage.sh   # dist/OxiTone-*.AppImage  (appimagetool on PATH)
```

## Running

```sh
./target/release/oxitone          # closing the window hides it; Quit or Ctrl-C removes OxiTone's nodes
./target/release/oxitone --hidden # start with only the tray icon
RUST_LOG=debug ./target/release/oxitone
RUST_LOG=info,oxitone::render=debug ./target/release/oxitone   # logs every rendered frame
```

The tray icon is a StatusNotifierItem. KDE Plasma and most panels show it as is; GNOME needs the [AppIndicator and KStatusNotifierItem Support](https://extensions.gnome.org/extension/615/appindicator-support/) extension (`gnome-shell-extension-appindicator` on Debian and Fedora, which the packages suggest but do not install). Panels that only support the old X11 tray protocol are not supported. Without a tray, closing the window still hides it: launch OxiTone again to show it, or quit from Settings.

Minimising works as usual (the window stays in the taskbar); only closing hides it to the tray.

Profiles live in `$XDG_CONFIG_HOME/oxitone/profiles/{output,input}/<name>.json` (default `~/.config/oxitone`), and the built-ins are created on first start. `state.json` next to them keeps the active profiles, the selected devices, whether each pipeline is on, the window size, the colour scheme, whether to start minimised to tray, and whether the last run had a system tray (a hidden start waits for one at login). "Start at login" writes `$XDG_CONFIG_HOME/autostart/io.github.oxitone.OxiTone.desktop`.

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
- [`docs/manual.md`](docs/manual.md): the user manual, one page per feature
- [`docs/architecture.md`](docs/architecture.md): structure, threads, graph handling
- [`docs/decisions.md`](docs/decisions.md): decisions with alternatives and reasons
- [`docs/performance.md`](docs/performance.md): measurements
- [`docs/gpu-support.md`](docs/gpu-support.md): stem removal on untested graphics cards, and how to report on one
- [`docs/releasing.md`](docs/releasing.md): release process, packages and repositories

## Licence

GPL-3.0-or-later. See [`LICENSE`](LICENSE).

The built-in RNNoise is under the BSD 3-clause licence ([`COPYING`](crates/oxitone-rnnoise-sys/rnnoise/COPYING)).
