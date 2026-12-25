# OxiTone on other audio systems

A study, not a plan: nothing here is decided or built. It asks what it would take to run OxiTone on PulseAudio without PipeWire, on ALSA without a sound server, on macOS and on Windows. It describes `develop` at `d61378c` (after M24) and the state of the platforms in December 2026.

Each statement about a platform is one of three kinds. **Checked** means it was tried for this study (see [What was checked](#what-was-checked)). A link names the source. Everything else is general knowledge or a judgement and should be confirmed before anyone builds on it.

## Summary

| Port | Feasible | Complexity | What decides it |
|---|---|---|---|
| Groundwork: one backend interface, one platform per build | yes | medium | needed by every port |
| PulseAudio | yes, all features | medium | two clocks; modules that outlive a crash |
| macOS, output | yes, without a driver | medium | process taps, macOS 14.2 or later |
| macOS, microphone | yes, with a plug-in for the audio server | large | needs an administrator to install it, and signing |
| Windows, with a virtual device from elsewhere | yes | large | suitable signed drivers exist ([below](#which-driver)); one cable per pipeline |
| Windows, with our own driver | yes | very large, less if an open driver is adapted | a kernel driver that Microsoft must sign |
| ALSA only | partly | medium to large | no way to move running applications; needs root once |

- **Most of the program is portable already.** `oxitone-dsp` type-checks for Windows and macOS without a change. `oxitone-core` needs one file changed. About 87 % of the Rust code is outside `oxitone-pw`.
- **The hard part is getting between the applications and the device**, not processing or playing audio. PipeWire makes that easy. PulseAudio comes close, macOS has a new and good way for output, and Windows has no way without a driver or a plug-in in its audio engine.
- **macOS output is the best next platform** for its cost. **ALSA only is the worst.**

## One platform per build

The requirement is that no build contains code for another platform. Taken literally, "no platform-specific code in any build" is impossible, because something has to talk to the audio system. This study reads it as: **a build contains the code of its own audio system and nothing of the others, and the shared crates contain no platform code at all.**

PipeWire, PulseAudio and ALSA are all Linux, so `cfg(target_os)` cannot tell them apart. Cargo features could, but they add up: two crates that each ask for a different backend would get both. A small program per backend avoids both problems:

```
shared, no platform code        backend, one per build       desktop, one per system
────────────────────────        ──────────────────────       ───────────────────────
oxitone-dsp                     oxitone-pw                   oxitone-desktop-linux
oxitone-core                    oxitone-pa                   oxitone-desktop-macos
oxitone-engine (interface)      oxitone-asound               oxitone-desktop-windows
oxitone-recorder                oxitone-coreaudio
oxitone-stems                   oxitone-wasapi
oxitone-app (becomes a library: UI and models)

programs: a short main.rs each, naming one backend and one desktop crate
  oxitone-pipewire · oxitone-pulse · oxitone-alsa · oxitone-macos · oxitone-windows
```

- `main` passes its backend and desktop crates to the shared app. No `#[cfg]` chooses a platform anywhere in OxiTone's own code. `cfg(target_arch)` in the DSP stays: it is about processors.
- Programs are built one at a time (`cargo build -p oxitone-macos`), so features of one do not leak into another.
- Third-party crates such as Slint have code for several systems. The compiler leaves out what is not for the target.
- **CI can enforce it.** `cargo tree -p <program> --target <target>` must not list another backend, and a search for `cfg(target_os`, `cfg(unix)`, `cfg(windows)`, `std::os::` and `libc::` in the shared crates must find nothing.
- On Linux this means three packages that exclude each other. A user of PulseAudio installs `oxitone-pulse`, and it does not turn into the PipeWire version when the system moves to PipeWire. It would still run there, through `pipewire-pulse`.

## What can be reused

Lines of Rust in `src`, unit tests included, vendored code left out.

| Part | Lines | Reuse | What stands in the way |
|---|---|---|---|
| `oxitone-dsp` | 5,224 | as it is | nothing. The SIMD kernels cover AVX2 and NEON |
| `oxitone-rnnoise-sys` | 49, plus C | builds with GCC for Windows | the build passes GCC's flags and asks for GCC's assembler, so Microsoft's compiler needs its own settings or `clang-cl` |
| `oxitone-core` | 6,402 | all but one file | `Wake` is an `eventfd`; two details in the store, below |
| `oxitone-recorder` | 2,065 | all but one function | `localtime_r`, for file names. LAME and Vorbis compile for Windows |
| `oxitone-stems` | 5,390 | most | thread name, priority, finding cards and libraries; engines, below |
| `oxitone-app` | 5,600, plus 3,893 of Slint | most | `bus.rs`, `signals.rs`, `autostart.rs` (343 lines) and parts of `main.rs` and `shell.rs` |
| `oxitone-pw` | 3,844 | the interface and the ideas | it is the backend |

Three parts of `oxitone-pw` are worth more than their size:

- **The interface.** `Command`, `Event`, `Device`, `PipelineConfig` and `EngineHandle` in `engine.rs` barely mention PipeWire. The app uses nothing else from the crate, apart from `spawn`, `InputListener` and the error type. This is where a common interface would go.
- **Following the device** (`device.rs`, 561 lines). The history of choices, unplugged jacks and the move to a card's new node have no PipeWire types, but they speak of nodes and metadata. The rules could move to the shared interface, fed by a plain list of devices.
- **Reconciliation** (`pipeline.rs`). Deriving the wanted state from a snapshot and changing only what differs suits every platform.

### Traps that would not show up as compile errors

- **`setpriority(PRIO_PROCESS, 0)`** in the stem worker lowers one thread on Linux. On macOS it compiles and lowers the whole process, the audio thread included. macOS needs a quality-of-service class instead.
- **`physical_cores()`** reads `/sys`. Without it the answer is 1, so the processor engine would run on one core and only seem slow.
- **`is_engine_thread()`** relies on new threads inheriting their creator's name, as on Linux. Elsewhere, a panic in a thread that Burn started would end the program.
- **The store syncs a directory** after each rename (`sync_dir` in `store.rs`). Windows does not open directories that way, so every save would report a failure although the file was written.
- **`validate_name`** rejects `/` and control characters. Windows also forbids `\ : * ? " < > |`, names such as `CON`, and a final dot or space.

### A `Wake` without platform code

The standard library's `Thread::unpark` can replace the `eventfd`. It keeps a wake that comes while the worker is busy, allocates nothing, and uses a futex on Linux, a dispatch semaphore on macOS and `WakeByAddressSingle` on Windows (read in the source of Rust 1.97). It needs the worker's handle before the first wake, and a flag beside it, because a thread can wake for no reason. This would remove a system dependency on Linux too. It has not been tried or measured.

### Stem removal

| Engine | Windows | macOS |
|---|---|---|
| Vulkan (Burn) | type-checks unchanged | needs the Vulkan SDK to build; Metal is the better choice |
| Metal (Burn) | – | Burn 0.20 has the feature, and the vendored `cubecl-wgpu` has the file. Needs selection, tuning and self-test like the other engines |
| CUDA (Burn) | `dlopen` and the search for the toolkit need replacing | does not exist |
| ONNX Runtime | type-checks; another library file to ship | not checked; another library file to ship |

The patches in `vendor` were made for faults seen with Vulkan and CUDA. Whether Metal needs others is unknown. Any new engine counts as untested until somebody runs it, as with graphics cards today.

### The desktop

| | Linux today | macOS | Windows |
|---|---|---|---|
| Window | Slint | Slint | Slint |
| Tray | StatusNotifierItem | menu bar; with a menu attached, a click opens it and [`clicked` does not fire](https://docs.slint.dev/latest/docs/slint/reference/window/systemtrayicon/) | notification area; works like today |
| Single instance | D-Bus name | socket in the user's folder, or the system's own handling of apps | named pipe or mutex |
| Start at login | desktop entry | login item | `Run` key of the user |
| Clean exit | signals | signals and the app's quit event | end-of-session message |
| Packages | deb, rpm, AppImage | app bundle, signed and notarised | installer, signed |

## Two clocks

This one problem separates the easy ports from the hard ones. PipeWire runs OxiTone's whole graph from the device's clock. Where OxiTone reads from one device and plays to another, each has its own clock, they drift apart, and sooner or later a buffer runs empty or full.

| | Clocks | Remedy |
|---|---|---|
| PipeWire | one | none needed |
| macOS output | one: tap and device share an aggregate device | none needed |
| PulseAudio | two: the null sink runs on [system time](https://wiki.freedesktop.org/www/Software/PulseAudio/Documentation/User/Modules/) | adjust the rate of the playback stream and let the server resample |
| ALSA loopback | two, by default | adjust the loopback's clock, or drive it from the sound card |
| Windows | two | resample in OxiTone |

A shared part would measure the fill level of the buffer between the two sides once per block and derive a small correction from it. That runs on audio callbacks, so it needs no timer. `rubato`, already a dependency, has an asynchronous resampler for Windows. It costs some latency and processor time.

## PulseAudio without PipeWire

**Verdict: the simplest port, with every feature. The number of users is small and shrinking.**

```
output: apps ─► oxitone_output (module-null-sink) ─monitor─► chain ─► real sink
input:  real source ─► chain ─► oxitone_input_bus (module-null-sink)
                                  └─monitor─► oxitone_input (module-remap-source) ─► apps
```

**Stack:** `libpulse-binding` 2.30 (the C library) with its threaded main loop. The [`pulseaudio`](https://docs.rs/pulseaudio) crate speaks the protocol in pure Rust and would avoid the C library, but is young (0.3).

**Works as on PipeWire** (checked with PulseAudio 16.1):
- Making `oxitone_output` the default moves a stream that is already playing to it.
- Removing the sink moves the stream back to the real device. Creating it again with eight channels and making it the default takes the stream back, so changes of layout can work as they do today.
- The signal passes at exactly its level, on both paths.
- `oxitone_input` appears as an ordinary source, not as a monitor.

**Different:**
- **The modules stay after a crash** (checked). PipeWire removes a dead program's nodes; PulseAudio keeps the sink, still the default, and the system is silent. OxiTone has to clear leftovers when it starts, and a crash needs an answer of its own, such as a small helper that waits for the main program to end.
- **The monitor follows the sink's volume** (checked), on PulseAudio's own scale: 50 % is −18 dB. The compensation of D64 carries over, with other numbers.
- **More latency.** Two streams instead of one node. A few tens of milliseconds seem likely, but this was not measured.
- **The audio thread is ours to make real-time**, through `rtkit`.
- PulseAudio reports changes as events, so nothing needs polling.

**Set aside:** `module-ladspa-sink` runs the chain inside the server, on one clock and with no extra latency. But a crash there takes the sound server down, settings are hard to change while it plays, and stem removal does not fit. A module of our own would have to match each PulseAudio version.

**Size:** a new backend of perhaps half to two thirds of `oxitone-pw`. The existing test setup with null sinks can be used almost as it is.

## ALSA only

**Verdict: possible for a fixed setup, such as a music player. It cannot feel like OxiTone on a desktop.**

ALSA has no server between applications and the card, so nothing can redirect a running application.

```
apps ─► "default" in asound.conf ─► dmix ─► Loopback,0 ┄kernel┄ Loopback,1 ─► chain ─► hw device
```

**Stack:** the [`alsa`](https://docs.rs/alsa) crate (0.12) and the kernel module `snd-aloop`. This is how [CamillaDSP](https://github.com/HEnquist/camilladsp-config) filters a whole system.

**What does not work, or not well:**
- **Root is needed once**, to load `snd-aloop` at every start of the system.
- **Switching on and off** means rewriting the user's ALSA configuration. Applications read it when they open the device, so running ones do not notice.
- **While OxiTone is not running**, applications play into the loopback and nothing is heard, unless the configuration is changed back first. After a crash it is not.
- **Following the device** has to be built from kernel events. Bluetooth usually needs a sound server anyway.
- **Rate and layout are fixed** by the configuration. The bit-exact and multichannel paths that people choose plain ALSA for are lost.
- Applications that open `hw:` devices directly are not affected.

**The clock:** the loopback runs on a system timer by default. Its rate can be adjusted, which CamillaDSP does, or its [timer source](https://www.diyaudio.com/community/goto/post?id=7576062) set to the playback card, with care at the start because each side then waits for the other. Newer kernels also allow [timers driven by a program](https://docs.kernel.org/6.12/sound/utimers.html).

**The alternative** is an ALSA filter plug-in loaded into each application. It needs no root, has no second clock and adds no latency. But every application would run its own chain before mixing, so the limiter would no longer protect the sum, stem removal would load a model per application, and a crash would end somebody else's program. Sandboxed applications would not find the plug-in.

**Size:** the backend itself is small. The configuration, the setup and explaining the limits are the work.

## macOS

### Output

**Verdict: the best candidate. No driver, no root, and one clock.**

Since macOS 14.2 a program can [tap what other programs play](https://developer.apple.com/documentation/coreaudio/capturing-system-audio-with-core-audio-taps.md) and mute the original while it does.

```
all apps but OxiTone ─► process tap (mutes the original) ┐
                                                         ├ private aggregate device ─► one callback: chain
output device  ◄─────────────────────────────────────────┘
```

**Stack:** `objc2-core-audio` 0.3 for the bindings, or the `coreaudio` crate, which wraps taps. [`eqtune`](https://docs.rs/crate/eqtune/0.2.0/source/ARCHITECTURE.md) is a system-wide equalizer in Rust built in just this way, and the best reference. Another developer did the same for [a volume control](https://developer.apple.com/forums/thread/848578) with public interfaces only.

**Better than on Linux:**
- There is no virtual device. The user's device stays the default, so volume, the choice of device and Bluetooth stay with the system.
- If OxiTone ends, the original is heard again. A tap belongs to its program.
- Capture and playback share one clock and one callback.

**To watch:**
- The user must allow the recording of system audio once. The app bundle needs `NSAudioCaptureUsageDescription`.
- `eqtune` looks for a new default device every 100 ms. Core Audio reports it as a property change, so OxiTone needs no polling.
- **More than two channels:** a tap can mix down to mono or stereo, or take a chosen stream of a device as it is. The second should give 5.1 and 7.1, but nobody was found who does it.
- Developers report [lower levels on devices with many outputs](https://developer.apple.com/forums/thread/806799) (−12 dB with four pairs) and [taps that go silent](https://developer.apple.com/forums/thread/825780) until tap and device are made anew. Both would need handling.
- How protected content behaves is unknown.
- Older versions of macOS would need the plug-in described next, for output too.

### Microphone

A virtual microphone needs an [audio server plug-in](https://developer.apple.com/documentation/coreaudio/creating-an-audio-server-driver-plug-in). It runs in user space, but goes into `/Library/Audio/Plug-Ins/HAL`, which takes an administrator and a restart of the audio server.

- [`tympan-aspl`](https://docs.rs/crate/tympan-aspl/0.1.0) allows one in Rust. It is at 0.1, and its authors report that macOS 15 refuses such a plug-in without a proper signature. [`libASPL`](https://github.com/gavv/libASPL) is the established choice, in C++.
- [BlackHole](https://github.com/ExistentialAudio/BlackHole) is a finished one under GPL-3.0, so its licence suits OxiTone. The user could also install it separately.
- The plug-in and the microphone have separate clocks again.

It makes sense to ship output first and leave the Input tab out of the macOS version until this exists.

### Distribution

Without a paid Apple developer account the system warns against the app or blocks it, and the plug-in is not realistic. Testing needs a Mac: hosted CI can compile, but has [no audio hardware](https://docs.rs/crate/tympan-aspl/0.1.0).

**Size:** output is a backend of about half of `oxitone-pw`, plus the desktop crate and the Metal engine. The microphone is a second project of similar size.

## Windows

**Verdict: feasible, and signed drivers that make it possible exist. It is still the only port that depends on somebody else's driver.**

There is no counterpart to macOS's taps. Windows can [capture other programs' audio](https://learn.microsoft.com/en-us/samples/microsoft/windows-classic-samples/applicationloopbackaudio-sample/), without a way to silence the original, so everything would be heard twice. That leaves two ways.

### A: virtual device

The same structure as on PulseAudio: applications play to a virtual device, OxiTone captures it and plays to the real one. A virtual microphone works the same way.

**Stack:** `wasapi` 0.28 or `windows` 0.101 for WASAPI in shared, event-driven mode, a resampler between the clocks, and a virtual audio driver.

A driver of our own is the problem:
- It is a kernel driver in C++, from Microsoft's [SysVAD](https://learn.microsoft.com/en-us/samples/microsoft/windows-driver-samples/sysvad-virtual-audio-device-driver-sample) or its [simple sample](https://learn.microsoft.com/en-us/samples/microsoft/windows-driver-samples/simple-audio-sample-device-driver).
- Microsoft must sign it. That takes a hardware developer account and an [extended validation certificate](https://learn.microsoft.com/en-us/windows-hardware/drivers/dashboard/code-signing-attestation), and Microsoft's cheaper signing service [is not accepted](https://learn.microsoft.com/en-us/answers/questions/5866910/hardware-program-verification-using-azures-trusted). One developer there puts the certificate at about $300 a year.
- [FxSound](https://github.com/fxsound2/fxsound-app) works this way. Its program is AGPL, but building it needs the driver from its installer.

So the first version would use a driver from elsewhere.

#### Which driver

Since an update in April 2026, Windows 11 [no longer trusts kernel drivers with the old kind of signature](https://techcommunity.microsoft.com/blog/winhec-online-blog/driver-quality-initiative-end-of-year-update/4584202), apart from a list of well-known ones. A driver has to carry Microsoft's signature, or users would have to weaken their system. That rules out most open drivers.

| Driver | Microsoft's signature | Channels | Licence | Suits |
|---|---|---|---|---|
| [VB-CABLE](https://vb-audio.com/Cable/) (Pack46, Nov 2026) | yes, by two reports ([1](https://github.com/moq-dev/moq/pull/10169), [2](https://github.com/gabrielbosse1/cardboardplusplus/pull/27)) | [up to 7.1](https://vb-audio.com/Cable/VBCABLE_ReferenceManual.pdf), 192 kHz | donationware; may not be passed on without a distributor's licence | **output** |
| [UnitraMic](https://github.com/unitra-ai/Unitra.Mic.Driver) (v0.1.0) | yes, by [one report](https://github.com/ghzcool/MicBridge/releases/tag/v1.2.0) and its authors | not stated | MIT; may be shipped with OxiTone | **microphone**, perhaps stereo output |
| [Virtual Audio Cable](https://vac.muzychenko.net/en/download.htm) 4.71 | its own certificate; Microsoft's not confirmed | [8, more with limits](https://vac.muzychenko.net/en/manual/features.htm) | 15 to 50 USD; the free Lite version is for private use, with one stereo cable at 48 kHz | those who own it |
| [Virtual Audio Driver](https://github.com/VirtualDrivers/Virtual-Audio-Driver) (25.7.14) | none found: signed with SignPath's certificate, and its README asks for test mode | not stated | MIT | no |
| [Echoline](https://github.com/1elevenop/Echoline) | not yet; planned | not read | GPL-3.0 | worth watching |

**VB-CABLE for output.** It is the only candidate that is signed, free to use, maintained and known to carry 7.1. It also has a version for ARM64. What applications play to *CABLE Input* comes out at *CABLE Output*, where OxiTone captures it.
- Its [terms](https://shop.vb-audio.com/en/content/3-Terms-of-use) do not let OxiTone include it. The user downloads it from VB-Audio. OxiTone can look for it, explain and link to it. Another program [downloads it from there after asking](https://github.com/AroseEditor/Vesper-Audio) and checks the hash and signature; whether the terms allow that is a question for VB-Audio.
- Installing needs an administrator and a restart. Its latency can be set in its control panel, and how low it goes has to be measured.
- One cable carries one direction. A second one for the microphone (A+B) needs a donation.

**UnitraMic for the microphone.** It is the same kind of cable, speaker to microphone, and can be installed by OxiTone's own installer, as other programs do. So VB-CABLE and UnitraMic together would cover both pipelines at no cost.
- It is young: nine commits, x64 only, no release published on its page.
- Channels, rates and latency are not documented. They must be read from its source and tried.
- Its name appears in Windows, and changing it would need a new signature.
- [Windows made its speaker the default device](https://github.com/ghzcool/MicBridge/releases/tag/v1.3.0) after installation. OxiTone has to undo that.
- Its signature is an *attestation*, the simpler of Microsoft's two. Windows trusts it today, but such drivers [cannot be offered through Windows Update](https://learn.microsoft.com/en-us/windows-hardware/drivers/dashboard/code-signing-reqs).

**The clocks.** Virtual Audio Cable 4.70 lets a program [adjust the cable's clock while it runs](https://www.softpedia.com/progChangelog/Virtual-Audio-Cable-Changelog-2217.html), which would avoid resampling. Nothing like it was found for the other two, so OxiTone needs its own resampler.

**A driver of our own later.** UnitraMic is itself adapted from two open drivers and signed by way of SignPath and Microsoft's Partner Center, so there is a model to follow, and its MIT licence allows building on it. [OSSign](https://ossign.org/) offers certificates and attestation to selected open-source projects for free. According to [somebody who looked into it](https://github.com/dnullptr/BetterAudioBT/issues/1), it asks for six months of activity and takes no applications at the moment. The certificate may therefore not cost anything, but the upkeep of a kernel driver stays.

**The interface.** OxiTone should treat the driver as an ordinary pair of devices that the user or the installer chooses, not as something it is built for. Then any of these works, and one that disappears can be replaced.

**To try before starting,** on Windows 11 with Secure Boot and memory integrity on: both drivers install and load; 5.1 and 7.1 through VB-CABLE; formats of UnitraMic; the delay of each; volume, which VB-CABLE applies at its input; and both side by side.

#### The default device

Windows has no public interface for changing the default device. Programs use an undocumented one, or ask the user.

### B: effect inside the audio engine (APO)

Windows loads effects for a device into its own audio process. [Equalizer APO](https://sourceforge.net/p/equalizerapo/wiki/Documentation/) works this way, for output and microphone, without a virtual device, a second clock or noticeable latency.

- **It is not signed**, so it has to switch off Windows' protection of the audio path. Protected content may then refuse to play. A signed effect has to come [as a driver package and pass Microsoft's tests](https://learn.microsoft.com/en-us/windows-hardware/drivers/audio/windows-11-apis-for-audio-processing-objects).
- It is registered per device by an administrator, and [reinstalling the device's driver](https://github.com/dechamps/apo) removes it.
- It runs in `audiodg.exe` under another account, without access to the user's files. Profiles, meters, the recorder and stem removal would all go through shared memory to the program with the window.
- A crash takes down the sound of the whole system.

This splits OxiTone, which is one process today, into two. It suits an equalizer better than OxiTone with stem removal and a recorder.

**Recommendation:** A, with VB-CABLE for output and UnitraMic for the microphone. B only if latency turns out to matter more than everything else.

**Size:** the program's side is about as large as `oxitone-pw`, with the resampler and the desktop crate on top. A driver of our own, with its signing and upkeep, is a project in itself and probably larger than all other ports together.

## Features by port

| | PipeWire | PulseAudio | ALSA only | macOS | Windows A |
|---|---|---|---|---|---|
| Output effects | ✓ | ✓ | ✓ | ✓ | ✓ |
| Microphone effects | ✓ | ✓ | second loopback | with plug-in | with virtual microphone |
| Moves running applications | ✓ | ✓ | – | not needed | mostly |
| Follows the device | ✓ | ✓ | limited | ✓ | ✓ |
| 5.1 and 7.1 | ✓ | ✓ | fixed | likely, untested | if the driver has it |
| Extra latency | lowest | higher | higher | low | higher |
| Sound returns after a crash | ✓ | needs a helper | – | ✓ | needs a helper |
| Installs without administrator, apart from the package | ✓ | ✓ | – | ✓ (output) | – |
| Stem removal on a graphics card | CUDA, Vulkan | CUDA, Vulkan | CUDA, Vulkan | Metal, new | Vulkan, CUDA |
| Recorder | ✓ | ✓ | ✓ | ✓ | ✓ |

## If it becomes a project

1. **Groundwork, on PipeWire only.** Move the interface out of `oxitone-pw`, make the app a library, move the desktop parts into their own crate, replace `Wake`, fix the traps above. Behaviour stays the same and all tests keep passing. It is useful even without a port, because it lets the UI run against a pretend backend in tests.
2. **macOS, output.** The greatest gain for the effort. Begin with a small program that does nothing but tap, change the volume and play, to settle layouts, levels and permissions.
3. **PulseAudio.** Cheap to build and test here. It produces the clock correction that Windows needs.
4. **Windows with drivers from elsewhere:** output through VB-CABLE first, then the microphone through UnitraMic. Begin with the trials listed under [Which driver](#which-driver).
5. **macOS microphone**, and a driver of our own for Windows, only if there is demand and the signing is settled.
6. **ALSA only:** leave out, unless somebody asks for it with a concrete setup in mind.

**Questions to answer before starting**
- Which computers are there to test on? Nothing for macOS or Windows can be called working without one.
- Is an Apple developer account acceptable?
- May OxiTone depend on VB-CABLE, which is not open source and which users have to install themselves?
- Is a macOS version without the Input tab acceptable at first?

## What was checked

On Linux x86-64, without a Mac, a Windows computer or a sound card.

**Compiling.** `cargo check` with Rust 1.97 for `x86_64-pc-windows-gnu` and `aarch64-apple-darwin`. This checks types only: nothing was linked or run for either system. `x86_64-pc-windows-msvc`, the usual target for Windows programs, was not tried.

| Crate | Windows | macOS |
|---|---|---|
| `oxitone-dsp` | passes, with RNNoise compiled by MinGW | passes; RNNoise's C code left out, for lack of Apple's SDK |
| `oxitone-core` | passes once `wake.rs` is replaced | the same; `eventfd` was the only error |
| `oxitone-recorder` | one error, `localtime_r` | not checked: LAME needs Apple's SDK |
| `oxitone-stems`, no engine | passes without `prctl`, `setpriority`, `malloc_trim` | passes without `prctl` |
| … with `onnx` | passes, with the same changes | not checked |
| … with Vulkan | passes, with the same changes | stops, asking for the Vulkan SDK |
| … with CUDA | five errors, all in `open_cuda` | – |
| `oxitone-app` | not checked: it depends on `oxitone-pw` | not checked |

**PulseAudio** 16.1, with null sinks as devices: the points marked above, measured with a 1 kHz tone. Latency, drift, real devices and `rtkit` were not.

**ALSA, macOS and Windows** at run time: nothing. Those sections rest on the linked sources and on general knowledge. The Windows drivers were neither downloaded nor installed: their signatures are as others reported them, and the source of UnitraMic was not read.
