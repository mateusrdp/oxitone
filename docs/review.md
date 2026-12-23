# Code review (M23)

One review of the whole program at commit bc9fa44, before the listening tests. It covers every crate, the UI, the packaging and CI, and of the vendored crates only our own patches.

**How sure a finding is**
- *Tested*: reproduced with a small program or in the running app (own PipeWire session, null sinks, Xvfb).
- *Read*: follows from the code, not reproduced.

**Size:** S is a few lines, M up to about a hundred, L more.

**Status:** what became of each finding by the end of M23. *Declined* gives the reason. "Tested" there means that the fault was reproduced before and is gone after.

## 1. Bugs: audio and core

| # | Where | What happens | Change | Size | Sure | Status |
|---|---|---|---|---|---|---|
| A1 | `oxitone-dsp/src/bank.rs`, `oxitone-pw` `DspFilter` | One NaN or infinite sample from any application silences both equalizers, and everything after them, until the chain is rebuilt. Changing settings does not help, because the filter state is carried over. A finite but absurd sample (1e38) still gave +340 dB from the graphic EQ three seconds later. The other plugins recovered from NaN. | At the filter's input, replace samples that are not finite or are beyond ±1000 (+60 dBFS) by silence. Normal audio stays bit-identical. | S | Tested | fixed (D169), tested |
| A2 | `oxitone-core/src/plugin.rs` `Biquad::decode_settings`, `oxitone-app/src/ui/plugins/parametric_eq.rs` import | Imported or hand-edited EQ settings are not limited. `Gain 5000 dB` or `Preamp: 5000 dB` is imported without a warning and silences the output for good. All other plugins limit their settings. | Limit to the ranges the view offers, with a warning on import. | S | Tested | fixed (D173), tested |
| A3 | `oxitone-dsp/src/dynamics/gate.rs` `block` | The side-chain filter's state is not reset when it is not finite, as `Dynamics::detect` does. The gate recovered in the test, which used the default settings only. | Covered by A1; the same reset as in `Dynamics`. | S | Read | fixed by A1 |
| A4 | `oxitone-pw/src/pipeline.rs` `Owned::new` | An object that the server refuses is requested again at once. A lasting refusal would repeat as fast as the server answers, and fill the log. | Stop after a few failures in a row, until the graph changes. | M | Read | fixed (D170), tested: it was real, with 200 000 lines of log per second |
| A5 | `oxitone-pw` `DspFilter` | One output port without a buffer skips the whole chain for that cycle. | Process the ports that have one. | S | Read | fixed; not provoked live, and no test |
| A6 | `oxitone-dsp/src/dynamics/delay.rs` | The delay line plays old audio when its length goes from 0 to more. Only `Dynamics` with lookahead does that, which the app never uses. | Clear it, or remove the unused path (C5). | S | Read | fixed: removed with C5 |
| A7 | `oxitone-core/src/store.rs` `seed_builtin` | If the first start is interrupted, the remaining built-in profiles are never written. | Write to a temporary folder and rename it. | S | Read | fixed, with a test |
| A8 | `oxitone-core/src/store.rs` `write_atomic` | A settings file that is a symlink is replaced by a plain file. | Resolve the link first. | S | Read | fixed, with a test |
| A9 | `oxitone-pw` `EngineHandle::shutdown` | Waits without limit if the PipeWire thread hangs. | None: a time limit would need a timer, and quitting early could leave the default device on OxiTone. | – | Read | declined |

## 2. Bugs: app

| # | Where | What happens | Change | Size | Sure | Status |
|---|---|---|---|---|---|---|
| B1 | `parametric_eq.slint` preamp slider | Two drags in a row undo as one step (−1.7, 5.3, 15.2, then *Undo*: −1.7). All other sliders are right. | Add the missing `released`. | S | Tested | fixed, tested |
| B2 | `main.slint` name bar | Typing a name after *New…* and then choosing *Rename…* keeps the typed text. | Make the field anew for each action. | S | Tested | fixed, tested |
| B3 | `main.slint` name bar | *Delete* while the name bar is open shows both at once. | One bar at a time. | S | Tested | fixed, tested |
| B4 | `main.slint` name bar | An open bar stays when the tab changes, and then deletes or renames the other pipeline's profile. | Close it on a change of tab or profile. | S | Tested | fixed, tested |
| B5 | `parametric_eq.slint` `NumberField` | A value typed into the band table is used only after Enter. Leaving the field keeps showing it (500 Hz) while the band stays at 110 Hz. | Apply it on leaving the field. | S | Tested | fixed (D176), tested |
| B6 | `oxitone-app/src/model.rs`, `ui/plugins/stem_removal.rs` | After *Cancel*, a new download can be ended by the old one's late message. Both also write the same `.part` file. | Number the downloads, ignore messages of old ones, one part file each. | M | Read | fixed, with a test; no real download made |
| B7 | `oxitone-app/src/model.rs` `fetch` | A download that stalls never ends, and *Cancel* cannot end its thread. | A time limit for receiving data. | S | Read | fixed: at most one hour for a file |
| B8 | `oxitone-app/src/ui/transfer.rs` | The compressor's curve is not redrawn when the window moves to a screen with another scale, until the next edit. | Redraw on a change of scale. | S | Read | fixed; not tried with two screens |
| B9 | `graphic_eq.slint` at the smallest window (900 × 620) | The sliders from 8 kHz up lie outside the window and cannot be reached. | See G3. | M | Tested | fixed by G3, tested |

## 3. GUI proposals

The user saw a picture of each, before and after, and chose all of them. All are done (D175) and were checked in the running app.

| # | Now | Proposal | Size |
|---|---|---|---|
| G1 | The keyboard reaches neither the tabs nor the plugin list, so no plugin can be chosen without a mouse. Screen readers get no name for sliders, switches, drop-downs, number fields and knobs, and no role for tabs and plugins. | Tabs, plugins and knobs take the focus, with a visible ring; Space or Enter chooses, the arrow keys turn a knob. Every control gets a name. | M |
| G2 | The name bar can only be confirmed with Enter, which nothing says. | A button *Create*, *Rename* or *Duplicate* next to *Cancel*. | S |
| G3 | At the smallest window the graphic EQ is cut off (B9), and so is *Delete* in the band table. | Sliders share the width there, with every second label; *Delete* becomes ✕. The alternative is a larger smallest window, about 1090 px wide. | M |
| G4 | The name of a plugin that is off is hard to read, most of all on the selected row. | Stronger text; the switch already shows the state. | S |
| G5 | Without sound, meters show −180 dB or −60 dB, depending on whether audio streams. | "silent" at the bottom of the scale. | S |
| G6 | Without a microphone the Input tab says nothing about it. | "No input device", and the same for the output. | S |

Looked at and left alone: both colour schemes, the settings popup, the order and names of the plugins, and the choice of plugin when the tab changes (D123, the user's decision).

## 4. Changes of sound, delay, profiles or defaults

The user chose S1 a) and S3 a), which are done (D171, D172), and declined S2.

| # | Now | Options | Effect |
|---|---|---|---|
| S1 | *Calibrate* sets the shortest hop that the last 100 passes allow, with nothing to spare. One slightly slower pass later the view calls that hop too slow: 0.227 s on CUDA after 13 s, with 0.267 s offered, though no hop was late (M20). | **a)** *Calibrate* adds the 10 % that the offer already has. **b)** The warning waits until passes are 10 % over. **c)** Leave it. | a) More delay after calibrating, very roughly 50 ms on CUDA and 90 ms on Vulkan, estimated from earlier measurements. b) No change of delay, but a later warning. |
| S2 | `oxitone-pw/src/volume.rs` `gain_of`: OxiTone cancels the mean of the device's channel volumes. A device set off balance keeps its balance, and its loudness is right only on average. | **a)** Cancel each channel on its own, which also removes the balance set on the device. **b)** Leave it. | Only devices with unequal channel volumes. |
| S3 | `AutoGain::resume`: when the chain is rebuilt (rate, layout, order), all channel groups start from the first group's gain. | **a)** Each group keeps its own. **b)** Leave it. | Only with separate channel groups: no jump in level after such a change. |

A2 also changes the sound of a profile whose EQ values lie outside the ranges of the view. The app itself cannot make one except by an import.

## 5. Simpler code

No change in behaviour. The output is bit-identical before and after. All done, except for the constant names in C6: they are used in many files of the app and gain little.

| # | Where | Change | Size |
|---|---|---|---|
| C1 | `oxitone-app/src/ui/mod.rs` (1445 lines) | Split into model, engine events, profiles and the pushes to the window. | L |
| C2 | `oxitone-pw/src/pipeline.rs` (1368 lines) | Move the choice of device, and `Owned`, into modules of their own. | L |
| C3 | `oxitone-core/src/plugins/` | Gate, compressor and auto gain repeat the split into groups, the hand-over of state and the volume atomic; every plugin repeats the version check of its settings. Share them. | M |
| C4 | `oxitone-app/src/ui/plugins/` and the views | Rounding, chosen entries, `adjust` and meter positions are repeated in five plugins; `WINDOWS_S` repeats the stems crate's `WINDOWS`. The limiter's lookahead can use `Choice`. | M |
| C5 | `oxitone-dsp/src/dynamics` | Lookahead in `Dynamics` and some accessors serve only tests. Checked one by one, and removed where that holds. | M |
| C6 | `ChainController::set_profile`, the constant names in `core/plugins/mod.rs` | Small repetitions. | S |

**Performance:** reading found nothing on the audio thread that allocates, locks or logs, and no redraw without a change. No speed-up was proposed. The benchmarks before and after are in [performance.md](performance.md), "After the code review (M23)".

## 6. Comments, texts and packages

All fixed.

| # | Where | Change |
|---|---|---|
| D1 | `ui/mod.rs` | The comment on `transfer`, and its `allow(dead_code)`, are out of date, since the compressor uses it. The comment of `with_tab` sits on `read_meter`. |
| D2 | `core/plugins/mod.rs` | Points to a file that is not in the repository. |
| D3 | `graphic_eq.rs` | Speaks of steps of 0.1 dB; the slider's are 0.5 dB. *Only half true:* 0.5 dB holds for the arrow keys, and dragging is rounded to 0.1 dB as before. The comment now says so. |
| D4 | README, manual (first line), desktop entry, AppStream data, `.deb` and `.rpm` descriptions | Describe an equalizer, some of them one "without added latency". Noise reduction, the limiter and stem removal do add some. The README's status ends at M7. |
| D5 | README, `docs/decisions.md` | EasyEffects as a model: the README's two mentions go, and the decisions give OxiTone's own reason. |
| D6 | `docs/plan.md`, M6 | Says that each tab keeps its selected plugin; D123 changed that. |
| D7 | `docs/architecture.md` | "Three kinds of threads" above a table of eight; the stem worker and the download thread are missing from it. |
| D8 | Packages | Notices are included for RNNoise and ONNX Runtime, but not for the Rust libraries linked into the program, whose licences ask for it. Generate them from the manifests, together with `docs/Credits.md`. |

## 7. Not tested

- AMD, Intel and other Nvidia cards, real sound cards, 5.1 devices, and PipeWire versions other than the one installed.
- A real screen reader. The names and roles were read from the accessibility bus.
- Wayland: the interface was looked at under X11 only.
- Everything marked *Read*, unless its status says otherwise.

## 8. Found while fixing

- `pipeline.rs`: a chain rebuilt for a new layout did not report its rate, so the curves could be drawn for the wrong one. Fixed.
- *Later:* a real 5.1 device, a real screen reader and other graphics cards stay open; the listening tests at the end of [plan.md](plan.md) and [gpu-support.md](gpu-support.md) hold them.
