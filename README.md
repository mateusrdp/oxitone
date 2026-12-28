# OxiTone

Audio effects for PipeWire: everything your computer plays, and your microphone, through equalizers, dynamics, noise reduction and stem removal, with a recorder. Written in Rust.

| Output, light | Input, dark |
|---|---|
| ![The parametric equalizer on the output, light scheme](docs/screenshots/output-light.png) | ![The input pipeline, dark scheme](docs/screenshots/input-dark.png) |
| ![The parametric equalizer on the output, dark scheme](docs/screenshots/output-dark.png) | ![The input pipeline, light scheme](docs/screenshots/input-light.png) |

## What it does

OxiTone puts a virtual output device, and if you want a virtual microphone, between your applications and the real devices. Each has its own chain of plugins, which you can switch on and off and drag into any order.

| Plugin | Output | Input | Delay |
|---|:-:|:-:|---|
| [Graphic EQ](docs/manual/graphic-eq.md): 32 bands, corrected so that you get the curve you set | ✓ | ✓ | none |
| [Parametric EQ](docs/manual/parametric-eq.md): any number of bands, edited on the curve; reads and writes Equalizer APO and AutoEQ files | ✓ | ✓ | none |
| [Bass enhancer](docs/manual/bass-enhancer.md): lets small speakers suggest deep bass | ✓ | | none |
| [Auto gain](docs/manual/auto-gain.md): brings quiet and loud material to a similar level | ✓ | ✓ | none |
| [Compressor](docs/manual/compressor.md) | ✓ | ✓ | none |
| [Limiter](docs/manual/limiter.md): keeps boosts from clipping | ✓ | ✓ | none to a few ms |
| [Noise reduction](docs/manual/noise-reduction.md) with RNNoise | | ✓ | some ms |
| [Noise gate](docs/manual/noise-gate.md) | | ✓ | none |
| [Stem removal](docs/manual/stem-removal.md): takes vocals, drums, bass, guitar or piano out of music, for playing along | ✓ | | 0.5 to 2 s |
| [Recorder](docs/manual/recorder.md): saves what is played, with the microphone if you like, as WAV, FLAC, MP3 or Ogg Vorbis | ✓ | | none |

- **Any channel layout**, from mono to 7.1 and beyond, with settings for all channels, for each speaker group or for each channel.
- **Profiles** for each pipeline, with built-in ones for music, films, games and voice. Everything is saved as you go, and can be undone.
- **See what you hear**: a live [spectrum and waveform](docs/manual/visualizer.md) at the top of the window, in colours that show how close the sound is to clipping.
- **Follows your devices** when you plug in headphones or change the default, and keeps the volume where it was.
- **Light on the machine.** The audio thread never allocates, locks or waits. Nothing polls, and the window draws only when something changes. Both equalizers on stereo take under 1 % of the time available ([measurements](docs/performance.md)).
- **Stays in the tray** when you close the window. Everything but the order of the plugins can be changed with the keyboard alone.

The [manual](docs/manual.md) explains every feature.

### What has been tested, and what has not

OxiTone is developed on Debian sid and tested mostly with virtual devices. Not tried by the project so far: real 5.1 and 7.1 devices, and the interface with a real screen reader.

Stem removal needs a capable graphics card or a fast processor, and a model that it downloads on a click (55 or 84 MB, licence unclear and probably non-commercial). It was tested on **one** card, an Nvidia GeForce RTX 3080 Ti. Nobody has tried AMD, Intel or other Nvidia cards yet. OxiTone says so when it finds one, and [a report](docs/gpu-support.md) helps.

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
packaging/notices.py check      # docs/Credits.md names every dependency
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
- [`docs/plan.md`](docs/plan.md): what was built when, and what is open
- [`docs/review.md`](docs/review.md): the code review of milestone 23
- [`docs/platform-ports.md`](docs/platform-ports.md): a study of ports to PulseAudio, ALSA, macOS and Windows

## Support OxiTone

If OxiTone is useful to you, you can buy its author a drink:

[![Donate with PayPal](assets/paypal-donate-button.png)](https://www.paypal.com/donate/?business=4QYDZY4RP8V8L&no_recurring=0&item_name=Thanks+heaps!+You+rock!&currency_code=AUD&source=qr)
<img src="assets/DonationQRCode.png" alt="OxiTone Donation QR Code (PayPal)">

## Licence

GPL-3.0-or-later. See [`LICENSE`](LICENSE).

OxiTone stands on the work of others: [`docs/Credits.md`](docs/Credits.md) names it, with the licences.
