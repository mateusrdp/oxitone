# Architecture

OxiTone is one process that owns both its PipeWire graph objects and its UI. It has no daemon. Its threads, of which only the last must never wait:

| Thread | Runs | Talks to others through |
|---|---|---|
| Main (Slint) | UI, the edited profile, curve evaluation and drawing | `EngineHandle` (commands), `slint::invoke_from_event_loop` (events) |
| `oxitone-saver` | debounced profile and state writes, file operations | an `mpsc` channel |
| `oxitone-signals` | waits for SIGINT, SIGTERM and SIGHUP | `slint::invoke_from_event_loop` |
| zbus (its executor and I/O threads) | the session bus: `Activate` from a later launch | `slint::invoke_from_event_loop` |
| `oxitone-tray-host` | blocks on `NameOwnerChanged` for the tray host | `slint::invoke_from_event_loop` |
| ksni (inside Slint's tray) | the StatusNotifierItem and its menu | Slint's own channel into the event loop |
| `oxitone-pw` | PipeWire main loop: registry, metadata, nodes, links | the command channel, an event callback |
| `oxitone-model` | one download of a separation model, while it runs | `slint::invoke_from_event_loop` |
| `stems` | the engine of stem removal and its passes, once the plugin has been switched on | rings and an `eventfd` from the audio thread, `slint::invoke_from_event_loop` |
| `stems-cards` | looks for graphics cards once, when the view of stem removal is first opened | `slint::invoke_from_event_loop` |
| `oxitone-recorder` | encodes and writes one recording, while it runs | a ring and an `eventfd` from the audio thread, `slint::invoke_from_event_loop` |
| PipeWire data loop | the filters' real-time `process` callbacks (one filter per pipeline) | lock-free hand-over rings only |

Everything is event-driven. The main loop wakes only for PipeWire events and commands, the UI only for its own events, and the audio thread only for graph cycles. Nothing polls and nothing waits on a timer.

## Crates

```
oxitone-app ──► oxitone-pw ──► oxitone-core ──► oxitone-dsp ──► oxitone-rnnoise-sys
     ├──────────────────────────────┤
     ├──► oxitone-stems ────────────┤
     └──► oxitone-recorder ─────────┘
```

- **`oxitone-dsp`** holds the pure DSP. It covers RBJ biquad design, the analytic response used for curves, the K-weighted loudness change used to level-match the built-in curves, the SIMD multichannel `BiquadBank`, the graphic EQ solver with band-interaction compensation, the parametric EQ, and the dynamics core (detector, curve, ballistics, sliding maximum, fast log2/exp2) shared by the noise gate (a state machine on the same detector, D87), the limiter (D92) and the compressor, the bass enhancer's design, shaper and mixer, the auto gain engine, noise reduction (`denoise`: framing, resampling and mix around RNNoise), a seeded pink noise source, a time-domain K-weighting, the visualizer's `spectrum`, and `guard`, which takes broken samples out of the input (D169). It has no I/O, and its processing path never allocates.
- **`oxitone-rnnoise-sys`** builds RNNoise 0.2 and its model from vendored sources, with run-time SSE4.1 and AVX2 kernels (D112).
- **`oxitone-core`** holds the host-independent model. It contains no PipeWire or UI code:
  - `ChannelLayout` and channel groups;
  - the `Processor` trait and `Chain`, and the lock-free `handover`;
  - the plugin model, its registry (a catalogue and a default order per pipeline), the meter slots and the built-in plugins;
  - `ChainController`, which builds chains from the registry and the profile;
  - profiles, the store and the debounced `Saver`;
  - Equalizer APO import and export;
  - `ring` and `wake`, through which the audio thread hands audio to a worker (stem removal, recorder);
  - `scope`, through which it hands what a pipeline sends out to the visualizer.
- **`oxitone-pw`** holds the PipeWire integration: the engine thread, the safe `DspFilter` wrapper over `pw_filter`, the registry model (`Graph`), the reconciliation shared by the output and input pipelines (`Pipeline`), the choice of the device (`device.rs`) and the objects created on the server (`owned.rs`).
- **`oxitone-app`** is the binary: the Slint UI (`src/ui`, `ui/*.slint`), the curve renderer, the tray (`src/ui/shell.rs`), single-instance handling (`src/bus.rs`), the autostart entry (`src/autostart.rs`), and start-up and shutdown. Its manifest also carries the `.deb` and `.rpm` metadata.

- **`oxitone-stems`** holds stem removal: the network, the engines that run it (CUDA and Vulkan through Burn, ONNX Runtime on the CPU), the stream around it, and the plugin (M17 to M21). Only the app depends on it. The audio thread writes a ring and wakes a worker over an `eventfd`; the worker runs the network and writes finished stems into a second ring; the output is the delayed original minus those stems (D135). Without the features `gpu` and `onnx`, as in its own tests, it builds without any engine. A GPU engine is tuned for each model and window on its own, tested, and tuned again at most twice if that fails (D163 to D165). `cards.rs` lists the graphics cards and chooses one without loading an engine, and a Vulkan tuning belongs to its card (D167). `stems-bench report` is what contributors with other cards run (D166, `docs/gpu-support.md`). `vendor` holds the patched Burn crates. See its README.

- **`oxitone-recorder`** holds the recorder: its plugin, the side of the audio thread, the worker and the four file formats (M24). Only the app depends on it.

## Real-time data flow

```
control side (oxitone-pw thread)               audio thread (pw data loop)
────────────────────────────────               ───────────────────────────
Command::SetProfile(profile)
  → ChainController::set_profile
    → per changed plugin: PluginControl::apply
      → coefficients per group (GraphicDesigner / Parametric)
      → BankData::new (allocates, packs lanes)
      → StateSender::send ── mailbox ───────►  BankProcessor: begin_transition
        (replaces unread state)                10 ms crossfade old → new
  StateSender::collect ◄── rtrb ────────────   retire old BankData (no free here)
  (drops it)

rate or layout change
  → ChainController::build ── mailbox ──────►  DspFilter RtData: adopt the new Chain
  ◄── rtrb ─────────────────────────────────   retire the old Chain (at once)

plugin order change (D76)
  → ChainController::set_profile
    → build + Chain::with_fade_in ── mailbox ►  new Chain adopts the old one;
      (allocates scratch buffers)               both run on the same input:
                                                100 ms old heard, new warms up,
                                                then 10 ms crossfade
  ◄── rtrb ─────────────────────────────────   Chain::take_finished: retire the old

stem removal (D135, D147)                      StemProcessor, once per block
  worker thread "stems" (nice 10)                input ──► ring of the original
    ◄── eventfd, one write per hop ───────────    a hop is complete
    one pass per channel pair                    delayed original − amount × stems
    ── ring of finished stems ───────────────►   (faded to the original when late)
  events ──► StemHost ──► invoke_from_event_loop ──► the view

recorder (D180)                                RecorderProcessor, once per block
  worker thread "oxitone-recorder"               audio ──► ring of at least 4 s
    ◄── eventfd, four writes per second ──────    (the audio stays as it is)
    maps channels, encodes, writes the file
  events ──► Recorder ──► invoke_from_event_loop ──► the view

visualizer (D186)                              DspFilter, after the chain, while watched
  UI, once per rendered frame ◄── ring ───────   output of the pipeline
```

The mailbox holds at most one state: a newer one replaces an unread one, so a suspended device (whose process callback does not run) never makes updates pile up or get lost.

Each callback of the audio thread does the following:

1. Set FTZ/DAZ.
2. Adopt any queued chain. A chain built for a new plugin order keeps the old one running until it has faded in; any other chain retires it at once.
3. Copy each input port into the corresponding output buffer, with silence in place of samples that are not finite or beyond ±1000 (D169). An output port that got no buffer in this cycle is processed into a spare one, so that the others are still heard.
4. Run the chain in place on the output buffers. This is skipped while the graph rate differs from the chain's rate, until the control side delivers a chain prepared for the new rate.
5. Copy the output buffers into the `Scope`'s ring, if the visualizer is watching this pipeline.

The callback takes no locks, does no logging, makes no system calls except one `write` to an `eventfd` when the graph's rate changes, never allocates or frees, and never drops the last reference to an `Arc`. Its per-cycle table of channel slices reuses one allocation.

## Plugin model

```
Registry (catalogue + one default order per pipeline) ── Plugin (object-safe)
                            ├─ info(): id, name, settings_version
                            ├─ default_settings() / decode_settings(version, json)
                            └─ instantiate(rate, layout, initial, meters) → (Processor, PluginControl)

BiquadPlugin (typed) ──Biquad<P>──► Plugin
   Settings (serde), Designer (per rate), stages(designer, settings)
```

- **Control side.** `Plugin` describes a plugin and is stateless. `instantiate` creates, for one prepared chain, the real-time `Processor` and a `PluginControl` whose `apply` turns settings into processor state and hands it over. Native EQs implement `BiquadPlugin`, which needs only a settings type, a designer built once per sample rate, and a function from settings to biquad stages.
- **Real-time side.** A `Processor` has `prepare(sample_rate, max_frames, layout)` and `process(&mut [&mut [f32]])`. Biquad plugins use `BankProcessor`. An LV2 or C-library plugin wraps its instance behind the same trait and implements `Plugin` directly, so the chain and host stay unchanged.
- **Per-pipeline sets** (D79). `Registry::register` adds a plugin to the catalogue, with a stable global index; `place(kind, id)` adds it to a pipeline's default order. Output and input may run different plugins. Profiles keep sections and order entries for plugins their pipeline does not run.
- **Pipeline defaults** (D118). `Registry::set_default_settings` gives a pipeline its own starting values for a plugin. The input uses them for voice levels (D119).
- **Gated channels** (D120). `Chain` passes each processor the channels that processors ahead of it gated in this block (`Processor::gated_channels`, one bit each). The noise gate reports them and auto gain holds on them.
- **Latency** (D80). `Processor::latency()` is in frames; the chain sums it, and the pipeline publishes the sum as the filter's ProcessLatency from the PipeWire thread whenever it changes.
- **Meters** (D81). `instantiate` hands a processor a `MeterWriter` for its plugin; `set(slot, f32)` is one relaxed atomic store. The UI reads the same slots through `Meters::read`.
- **Adding a plugin:** implement it in `oxitone-core/src/plugins/`, then add `register` and `place` lines to `register_builtin`. Its UI is a view in `oxitone-app/ui/plugins/` plus a `PluginUi` binding in `oxitone-app/src/ui/plugins/`, registered with one line each in `views.slint`, `globals.slint` and `plugins/mod.rs` (see the UI section).
- **Bass enhancer** (D83–D86). The first plugin that is not a biquad plugin: `BassEnhancer` implements `Plugin` directly. The control side sends an `Update` (two filter banks and per-channel shapers) through `handover`; `BassProcessor` low-passes into a band, shapes it, high-passes the result and mixes it into the dry signal in chunks of a scratch buffer, and does no work while every shaper is off. It runs in the output pipeline only. Its loudness compensation is measured by running the same processor over pink noise on the control side.
- **Noise gate** (D87–D91). `NoiseGate` implements `Plugin` directly. The control side builds a new `Vec<Gate>` on every `apply`; `GateProcessor` swaps it in, calls `Gate::inherit` so the decision state and sidechain history carry over, and sends the old gates back to the control side. It is the first plugin in the input default order, bypassed by default, and does no work while bypassed. Latency is 0. It publishes two meter slots: detector level and gain.
- **Limiter** (D92–D95). `Limiter` implements `Plugin` directly. The control side builds a whole `dynamics::Limiter` on every `apply`, with a gain per channel group and one for an LFE; `LimiterProcessor` warms the new one up and crossfades to it, so a change of lookahead does not click. It reports its lookahead as latency, runs in both pipelines, last in the default order, and publishes three meter slots: input peak, gain reduction and output peak.
- **Auto gain** (D98–D103). `AutoGain` implements `Plugin` directly, over `oxitone_dsp::auto_gain`: an `ebur128` analyser and a rate-limited gain per channel group. The control side builds a new engine on every `apply`; `AutoGainProcessor` lets it `inherit` the gain and window and returns the old one. It runs in both pipelines, before the compressor and limiter, has no latency, and publishes input loudness, gain and a carry flag. Next to them it keeps the levels of each channel position, from which every group of a rebuilt chain resumes (D172). `PluginControl::set_source_volume` gives it OxiTone Output's volume, which it takes out of the measurement (D104).
- **Compressor** (D105–D109). `Compressor` implements `Plugin` directly, with one `dynamics::Dynamics` stage per channel group. The control side builds new stages on every `apply`; `CompressorProcessor` lets them `inherit` the old state and returns the old ones, without a crossfade. The volume from `set_source_volume` is the detector's reference level. It runs in both pipelines, between auto gain and the limiter, has no latency, and publishes detected level, gain reduction and total gain of the first group.
- **Noise reduction** (D111–D117). `NoiseReduction` implements `Plugin` directly, over `oxitone_dsp::denoise`: one RNNoise state per channel behind a 10 ms block buffer, resampled when the rate is not 48 kHz. The states live as long as the processor; the control side only hands over parameters. It runs in the input pipeline only, first, reports its delay as latency while on, does no work while bypassed, and publishes voice activity.
- **Stem removal** (D146–D161). `StemsPlugin` implements `Plugin` over a `StemHost`, which the app creates once and which owns the only worker and engine. `instantiate` gives each chain a `StemProcessor` that shares the audio-side state with the others, so a new rate, layout or order never loads anything; `Processor::begin_overlap` tells the new chain of a reorder to follow the old one. It is registered from outside `oxitone-core`, as is the recorder: the app calls `register` and then `Registry::place_first` (`place_last` for the recorder). `PluginControl::apply` derives the delay from the settings at once, whatever the engine does. Amounts are atomics that the audio thread ramps to: always six, of which a four-stem model uses the first four (D157). `EngineSpec` (kind, model, window) decides whether the worker loads an engine anew. `ChainController::release` frees the engine when the pipeline is switched off.
- **Recorder** (D180–D185). `RecorderPlugin` implements `Plugin` over a `Recorder`, which the app creates once. A recording is a `Take`: a ring, an `eventfd` and a stop flag, shared by the audio thread and a worker that lives as long as the file. Starting one hands the `Take` to the processor through `handover`; stopping flags the worker, which does not depend on the audio thread, because a paused device runs no callbacks. A new chain gets the running `Take`, so a new order goes on in the same file: while both chains run, the new one fades the block that the old one wrote into its own, and the worker reads only up to `settled`, where nothing changes any more. A new rate or layout ends the `Take` and starts another. With the input included (D184), a `Take` has a second ring in stereo. `Tap` in `oxitone-pw` creates and links the node that hears the input, on `EngineHandle::listen_to_input`, and runs the processor that `Recorder::input_processor` makes; the worker adds the rings and limits the sum (D185). The recorder has no latency and leaves the audio untouched.
- **Curves.** `Plugin::response(rate)` optionally returns a `ResponseModel` that turns settings into biquad stages for drawing. `Biquad<P>` provides it for every biquad plugin.
- **Bypass** hands a bank an empty state. The bank crossfades to it and then skips processing.

## Channel groups and profiles

- **Groups.** A profile's grouping is `linked` (`all`), `roles` (`front`, `center`, `lfe`, `surround`, `rear`, `other`) or `individual` (position names such as `FL` or `AUX3`). Settings are keyed by group name, not channel index, and a group without settings falls back to the broader groups that contain it, then to the plugin's defaults. So a profile written for one layout works on any other.
- **Profiles.** Each profile is a JSON file under `$XDG_CONFIG_HOME/oxitone/profiles/{output,input}/<name>.json`, with app state in `state.json`. Each plugin's section sits under its stable id, with its own `settings_version`. `profile::migrate` upgrades older schemas. Unknown or undecodable sections and unknown fields are written back unchanged.
- **Order** (D75). A profile's optional `order` lists plugin ids; `Profile::chain_order` resolves it to registry indices, placing plugins it does not name after their registry predecessor, and the one given to `Registry::place_last` at the end (D182). Without it the registry order applies.
- **Controller.** `ChainController` owns the active profile. It builds each chain already in the profile's state and order, and on a profile change it applies new settings only to plugins whose effective per-group settings changed. Each distinct group is computed once, not once per channel. If the order changed, it builds a new chain instead and returns it for the pipeline to send (D76).
- **Saving.** `Saver` runs a writer thread. Snapshots are coalesced per file and written atomically (temporary file, fsync, rename, directory fsync) after a quiet period, capped at a maximum delay. While nothing is pending the thread blocks with no deadline. Renames and deletes run on the same thread after pending writes.
- **Built-ins.** Flat, Music, Movie, Game and Voice, and on the input also Microphone (D121), are written once, when a pipeline's profile directory is first created (the output ones other than Flat with the limiter on, D97, Movie with auto gain, D103, and Movie and Voice with the compressor, D110); from then on they are ordinary profiles. `presets.rs` defines each curve once as parametric bands, derives the graphic sliders from them, and level-matches both (D63).
- **Equalizer APO.** `apo::import` and `apo::export` convert between `ParametricEQ.txt` and parametric EQ settings. Skipped lines come back as warnings.

## UI

```
Slint callbacks ──► App (main thread)
                     ├─ Model: AppState, current tab, and per pipeline: profiles, active
                     │         profile, layout, groups, selected plugin and group, rate,
                     │         undo history
                     ├─ PluginUi bindings ──Editor──► App::edit_plugin
                     │                                  ├─ History::push (unless it extends the open step)
                     │                                  ├─ Profile::set_group_settings
                     │                                  ├─ EngineHandle::set_profile ──► PipeWire thread
                     │                                  ├─ Saver::save_profile (debounced)
                     │                                  └─ CurveSet::update(plugin) → render → Curves.image
                     ├─ engine events ◄── invoke_from_event_loop ◄── PipeWire thread
                     │   Device (target + layout), Devices, SampleRate, Streaming (each per pipeline), Stopped
                     ├─ Tray (SystemTrayIcon) ◄── pushes ── window state, pipeline, profiles
                     │        └── menu and clicks ──► the same App actions as the window
                     └─ Activate, tray host ◄── invoke_from_event_loop ◄── zbus threads
```

- **Pipelines and tabs** (D55). The Output and Input tabs choose which pipeline the host controls, plugin views and curves show and edit. Each pipeline keeps its own model: profiles and the active profile, the device's layout and channel groups, the device list and status, the selected plugin and group, and its sample rate. Engine events update their own pipeline's model and touch the window only when it shows that pipeline. A plugin edit names its target pipeline and group (`Target`); file dialogs pin the target before they open, so switching tabs while a dialog is open cannot send an import to the other pipeline. One `CurveSet` serves both tabs: switching re-evaluates every curve for the shown pipeline at its rate.
- **Files.** `src/ui/mod.rs` starts the window and binds its callbacks. `state.rs` is the model without window or engine, `push.rs` shows it, `events.rs` takes in what the other threads report, `profiles.rs` and `edits.rs` change it.
- **Host and plugins.** The host (`ui/main.slint`, `src/ui/mod.rs`) shows the pipeline switch, the device and profile selectors, the plugin list in processing order with bypass switches, and the channel-group selector. The list's rows are placed by hand so they can be dragged into a new order (D77); `App::rows` maps rows to registry indices, leaving out bypassed plugins other than the selected one when "Hide disabled" is on (D78), and everything else addresses plugins by registry index. Plugin views (`ui/plugins/`) talk to their Rust bindings through their own globals and edit settings only through an `Editor`. The selected plugin's view is chosen by plugin id in `views.slint`.
- **Keyboard and names** (D175). `Chooser` in `ui/focus.slint` gives the focus, its ring and Space/Enter to what is not a standard control: tabs, plugin rows and knobs. Every control has an `accessible-label`.
- **Undo and redo** (`src/ui/history.rs`, D66). Each pipeline keeps a history of whole-profile snapshots, up to 200 steps. Plugin edits, bypass switches and grouping changes push a step. `Editor::adjust` names the control being changed, and repeated adjustments of the same control extend the newest step, until the view calls `checkpoint` (a new drag or pinch, or a typed value). Undo and redo restore a snapshot through the same path as an edit (`commit_profile`, then push to the host and views). Activating another profile clears the pipeline's history. The window's root `FocusScope` holds the shortcuts, which key events that the focused element rejects bubble up to.
- **Channel groups** come from the current device's layout: switching the grouping calls `Profile::set_grouping`, and the group selector chooses which group's settings the views edit. Until the engine reports a layout, edits go to the linked group.
- **Profiles.** Switching loads the profile through `Saver::with_store`, after pending writes. Create, rename, duplicate and delete run there too and re-read the list. The active profile, the device choice, the pipeline switch and the window size are kept in `state.json`.
- **Curves.** `CurveSet` keeps one dB array per plugin, evaluated at one frequency per pixel column, and re-evaluates only the edited plugin. `CurveRenderer` draws the selected plugin's curve, filled to 0 dB, over the combined curve of the plugins that are not bypassed, with tiny-skia into one of two reused `SharedPixelBuffer`s. Slint draws the grid, labels and band handles on top, using the same axis mapping (`Curves` global, `curves::x_for` and `y_for`).
- **Meters** (D81). `Live.streaming` follows the shown pipeline's `Event::Streaming`. `MeterStrip` and `TransferView` read `Live.read(slot, animation-tick())` only while streaming, so they update once per rendered frame, only while visible, and nothing renders when audio stops or the page is hidden. The transfer curve is a static tiny-skia image (`src/ui/transfer.rs`), redrawn only when a plugin's curve is edited or the screen's scale changes; the live operating point is a Slint item driven by two meter slots.
- **Visualizer** (`src/ui/visualizer/`, `ui/visualizer.slint`, D186 to D189). `VisualizerUi.frame` is read like a meter, once per rendered frame while the shown pipeline streams. `Source` follows the pipeline's ring, `History` keeps the lowest and highest sample of 4096 stretches of the last 8 s, `Levels` holds the bars and the peak, and `Painter` draws all of it into one of two reused buffers. `App::watch_scopes` turns the copying on for the tab on show, whenever the tab, the window's visibility or the switch changes. Its height is limited to what the rest of the window can spare; the window's least height grows while it is shown.
- **Stem removal view** (`src/ui/plugins/stem_removal.rs`). It shows the host's `Status`, which arrives through `invoke_from_event_loop` when it changes, and the delay that `StemHost::delay_s` computes from the settings on show. Sliders for hop, lookahead and crossfade change the delay shown while they move, and the profile when they are released, because new lengths start the stream anew. A calibrated hop is written into the output profile whichever tab is shown. `src/model.rs` knows the source, size and hash of each model and downloads it on a thread of its own (D155, D158). The sliders are those of the chosen model. `StemHost::check_card` says whether the card was tested, and the view warns if not (D174). Explanations are tooltips of the `Info` icon in `ui/info.slint` (D160).
- **Recorder view** (`src/ui/plugins/recorder.rs`). It shows the `Recorder`'s status, which the worker reports once per recorded second, so nothing times it.
- **Rendering** happens only when a shown property changes. The view reports its physical size through `Curves.resized`, and the image is redrawn on edits, profile or group changes, rate changes and resizes. Nothing polls.
- **Window and tray** (`src/ui/shell.rs`, D44–D46):
  - The event loop runs until it is quit, so closing the window only hides it (no taskbar entry) and audio keeps being processed. A hidden window renders nothing. The geometry is saved whenever the window hides.
  - The tray is a separate Slint component without shared globals. The app pushes the window state and both pipelines' switches and profile lists to it wherever they change, and the tray's menu calls the same `App` actions as the window, so both always agree. Its Output and Input items act on their own pipeline whatever tab the window shows.
  - The tray icon is registered only while a StatusNotifierWatcher owns its bus name.
- **Single instance** (`src/bus.rs`, D47). At start-up, after the signals are blocked, the app claims `io.github.oxitone.OxiTone` on the session bus. If another instance owns it, the app calls its `Activate` (unless started with `--hidden`) and exits before touching profiles or the graph.
- **Settings.** A popup from the header holds the Appearance choice (D50), the start-minimised and autostart switches (`src/autostart.rs`, D48, D68), Quit, and a caption with the version and a link to the manual of that version (D74).
- **Panics** (D150). The program unwinds so that the stem worker can report an engine's panic. On every other thread a hook ends the program.
- **Start-up.** `main` first calls `prepare_environment`, which sets the variables Nvidia's libraries read and may only run while there is one thread.
- **Shutdown.** Quit from the tray or the settings, or a termination signal through the signal thread, ends the event loop. The geometry is saved if the window is still shown, the app drops (the saver writes what is pending), the engine tears down the graph, the recorder completes its file, and the bus name is released last.

## PipeWire graph

While a recording includes the input, `oxitone_recorder` (a filter without outputs, not passive) is linked to `oxitone_input`'s capture ports and, for the common clock, to the first output of `oxitone_output_chain`.

```
output:  apps ──► oxitone_output (support.null-audio-sink, Audio/Sink, audio.position = device layout)
                       │ monitor_*
                       ▼
                  oxitone_output_chain (pw_filter, N in / N out DSP ports, RT_PROCESS,
                       │                ProcessLatency 0, node.passive)
                       ▼
                  target sink (default sink, or the last real sink)

input:   target source (default source, or the last real source)
                       │ capture_*
                       ▼
                  oxitone_input_chain (pw_filter, as above)
                       │
                       ▼ input_*
                  oxitone_input (support.null-audio-sink, Audio/Source/Virtual) ──► apps
                       capture_* (monitor ports of the null sink, carrying the source volume)
```

**One implementation, two specs** (D51). `Pipeline` holds the reconciliation, the device choice, layout handling, the confirmed step-by-step teardown and the on/off logic. A `Spec` holds only what differs: node names, the virtual node's media class, which nodes qualify as devices, the default-device metadata keys, and which ports form the path. The engine owns one output and one input pipeline and reconciles both after every coalesced batch of changes; commands and events carry the pipeline kind. The two share no state, so each has its own chain, profile, device, layout, rate and switch.

**Reconciliation.** Registry and metadata callbacks only record changes and call `Scheduler::request`. That call sends one core `sync`. When the server answers it, every event queued before it has been handled, and `Pipeline::reconcile` runs once per pipeline against a consistent snapshot. Reconciliation is idempotent: it derives the desired graph and creates or removes only what differs. So startup, ports appearing one by one, unplugging, default changes and layout changes all take the same path. The first reconciliation waits until the default metadata's initial properties have arrived.

**Following the default device.** While a pipeline is on, OxiTone makes its virtual node the configured default (`default.configured.audio.sink` or `default.configured.audio.source`), so that applications play to OxiTone Output and record from OxiTone Input (D54):

- When the user picks a real device as the default, the configured default (`default.configured.audio.*`) names it and the effective default (`default.audio.sink` or `default.audio.source`) follows; that device becomes the target, and OxiTone takes the default back. While the configured default names OxiTone's node, the effective default is never taken as a choice: while OxiTone's node is being re-created for a new layout, it is only the session manager's stand-in (D73).
- While OxiTone's own node is the default, the session manager's own choice is hidden. What happens then depends on the device selection (D70):
  - **Follow active device** (the default) reproduces WirePlumber's rules. Each pipeline keeps a history of the real devices that became the configured default (the user's choices, and the one restored at startup), most recent first. The target is the most recent choice that exists and whose card route is not unplugged, then the current target, then the highest-`priority.session` available device. So reconnecting headphones chosen earlier takes them back, and unplugging a jack moves away from it. Choices and the target also remember their card (`device.name`): a card profile change (7.1 to stereo, A2DP to HFP) replaces the card's nodes with differently named ones, so a remembered device whose node is gone leads to its card's current device, and the choice is renamed to it. While the card's active profile provides a device of the pipeline's kind that has not appeared yet, the pipeline waits (unlinked) instead of detouring through another device (D72). The engine binds every `Audio/Device` and follows its `Route` and `Profile` parameters into the `Graph`; a node's route is its `device.id` and `card.profile.device`. The first reconciliation also waits for the cards present at startup.
  - **Follow system default** keeps the last real device as the target. If that device disappears, the highest-`priority.session` device takes over.
- Turning a pipeline off, or quitting, hands the configured default back, but only if OxiTone still holds it, so a pipeline that is off never overwrites the user's choice. Following the active device, it goes to the most recent choice, even if that is unplugged, so the session manager resolves it as it would have; otherwise it goes to the target.

**Feedback loops are impossible by construction** (D53). Every link OxiTone creates lies on one of the two paths above, and their ends are fixed:

- A pipeline's device is always chosen by `NodeInfo::is_device_for`: a node of media class `Audio/Sink` for output, or `Audio/Source` or `Audio/Source/Virtual` for input, and never a node whose name starts with `oxitone_`. The selector, a device pinned in `state.json` and the default metadata all go through it; a pin or default naming anything else is ignored.
- PipeWire exposes a sink's monitor as monitor ports of the sink node, not as a node of its own (`speakers.monitor` exists only in the PulseAudio API). An input device must be a source, so the input chain can never be fed from a monitor: not OxiTone Output's, and not a real sink's.
- OxiTone Input is an `Audio/Source/Virtual` node named `oxitone_input`, so it is neither a sink nor a non-OxiTone node and the output pipeline cannot play into it. OxiTone Output is named `oxitone_output`, so the input pipeline cannot record from it.
- The only links that touch OxiTone's virtual nodes are its own: monitor of `oxitone_output` → output chain, and input chain → inputs of `oxitone_input`.

So OxiTone's links form two separate chains, from a real source to OxiTone Input and from OxiTone Output to a real sink, and no OxiTone link joins them. The device filter is unit-tested (`graph::tests::devices_exclude_own_nodes_and_monitors`), and the live check steered the defaults and the pins at OxiTone's nodes and at monitors without one such link appearing. A loop would need links made outside OxiTone, for example a loopback source the user creates from OxiTone Output's monitor, chosen as the input device, while an app plays what it records from OxiTone Input back into OxiTone Output.

**Device choice and on/off.** A device chosen in the app (`Command::SetDevice` with a `DeviceSelection::Device(ChosenDevice)`) is the target while it exists, plugged in or not. A chosen device also remembers its card and description (`device_card`, `device_description` in `state.json`): after a card profile change it moves to the card's new node, waiting while that is being created, and the engine reports the new choice (`Event::Chosen`) for the app to store. The selector shows a missing chosen device by its description. Otherwise the pipeline follows the active device. The selector's first two entries pick what to follow, stored as `follow` (`active` or `default`) next to `device` in `state.json`. The engine reports the selectable devices (`Event::Devices`) and the target with its layout once its ports are known (`Event::Device`). When OxiTone Output is re-created for a new layout, the replacement gets the old node's volume (the engine follows OxiTone Output's `Props` like a device's), since it would otherwise start at 100%. Turning a pipeline off (`Command::SetEnabled`) hands the configured default to the target and removes the filter and the virtual node step by step; turning it on recreates them, and the default is taken back once the whole path to the device is linked.

**Volume.** OxiTone Output has `monitor.channel-volumes`, so its volume applies to the audio before the chain, on top of the device's own. The pipeline passes that volume to the chain for plugins that judge the level (D104). The engine therefore binds every sink that may be a device and follows its `Props` volume into the `Graph`. The output chain ends in a `GainProcessor` (`oxitone-core`), which the pipeline sets to the reciprocal of the device's gain on every reconciliation (a stored atomic, no rebuild; the audio thread ramps over one block). When OxiTone takes the default it also starts OxiTone Output at the device's volume. So a given volume sounds the same with the pipeline on or off, and the device's volume is never written (D64). The input pipeline does none of this.

**Layouts.** A sink's layout comes from its playback ports, a source's from its capture ports. A `support.null-audio-sink` virtual source flags its capture ports as monitor ports, so for a source without other outputs those count. When the target's layout changes, OxiTone retires its nodes step by step, each step waiting for the registry to confirm the previous one: unlink, destroy the filter, destroy the virtual node. It then recreates them with the new layout. The virtual node is recreated only when the positions actually differ. The new node keeps the same name and stays the default, so WirePlumber moves streams onto it; this was verified with a stream playing across a stereo → 7.1 switch of the output, and with a recording app across stereo → mono → stereo switches of the input.

**Object ownership** (`owned.rs`). Every object OxiTone creates is held as a proxy, and dropping the proxy is the only way it is destroyed. One that the server refuses is asked for five times in a row, and then not until the graph changes (D170). `pw_proxy_destroy` already sends `core.destroy`, so destroying the object any other way as well would destroy it twice.

**Idle input.** The filter is passive (D16), so the capture device and the input chain stay idle until an app records from OxiTone Input; turning the input pipeline on does not start the microphone by itself. If the device runs for another reason (an app recording from it directly), the chain runs with it.

**Sample rate.** The process callback compares the graph's rate with the last one it saw. When it differs, it stores it and writes to an `eventfd` (`rate.rs`), and the main loop builds a chain for the new rate off the audio thread (D162). A reconciliation cannot do this: it runs when the filter's state changes, before the first cycle at the new rate. Until the new chain arrives, audio passes through unfiltered. The two pipelines can run in different driver groups, so each reports its own rate. This was verified with `clock.force-rate` 96000 and back to 48000; an idle input chain is rebuilt when it next runs. The quantum needs no handling, because the bank processes any block length in fixed 64-frame chunks without scratch allocation.

**Shutdown** runs in three stages for both pipelines together, each confirmed by a server round-trip: restore the defaults and unlink, destroy the filters, destroy the virtual nodes, then quit. If the connection to the server is lost, the loop quits immediately.

## Packaging and releases

```
data/                desktop entry, AppStream metainfo, SVG and hicolor PNG icons
packaging/
  install-build-deps.sh   build dependencies on apt or dnf systems
  fetch-onnxruntime.sh    ONNX Runtime for the CPU engine → target/onnxruntime (D156)
  set-version.sh          stamps a release version into Cargo.toml and the metainfo
  build-deb.sh            cargo-deb            → dist/oxitone_X.Y.Z-1_amd64.deb
  build-rpm.sh            cargo-generate-rpm   → dist/oxitone-X.Y.Z-1.x86_64.rpm
  build-appimage.sh       AppDir + appimagetool → dist/OxiTone-X.Y.Z-x86_64.AppImage{,.zsync}
  sign-rpms.sh            rpmsign, verified against the exported key
  build-apt-repo.sh, build-rpm-repo.sh, build-site.sh   the Pages site
  notices.py              licences of the linked libraries; checks docs/Credits.md (D177)
  check-installed.sh, test-repo.sh                      install tests
.github/workflows/
  ci.yml        check: fmt, credits, clippy, tests (every push and PR)
  packages.yml  build + install-test all formats (PRs touching packaging; called by release.yml)
  release.yml   version → packages → signed GitHub release → repositories on Pages
```

- **One version source.** Versions live in the git tags. A build stamps the version into `Cargo.toml` and the metainfo inside its own checkout only, so the binary, both package managers and software centres report the same version and no branch is ever written (D21, D57).
- **Dependencies.** The binary links libpipewire and fontconfig; the windowing stack opens the X11, Wayland, xkbcommon and GL/EGL libraries with `dlopen`, so the `.deb` names them in `Depends` and the `.rpm` requires their sonames (D56). The GPU engines open Vulkan and CUDA the same way, but no package asks for them: without them the engine reports a reason and the original plays.
- **AppImage.** It contains only the binary, its data and ONNX Runtime; every other library comes from the system, because PipeWire, the graphics stack and the display libraries must match it (D60). Built on AlmaLinux 9, it needs glibc 2.34 and PipeWire 1.0. The autostart entry points at the AppImage file (`APPIMAGE`) when the executable runs from inside the AppImage's mount (`APPDIR`).
- **Repositories** (D59, D62). The Pages site is rebuilt on every final release from the assets of all final releases: apt at the root, dnf under `/rpm`, both signed with one key. The releases are the only state.
