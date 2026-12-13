# Architecture

OxiTone is one process that owns both its PipeWire graph objects and its UI. It has no daemon. The process runs three kinds of threads:

| Thread | Runs | Talks to others through |
|---|---|---|
| Main (Slint) | UI, the edited profile, curve evaluation and drawing | `EngineHandle` (commands), `slint::invoke_from_event_loop` (events) |
| `oxitone-saver` | debounced profile and state writes, file operations | an `mpsc` channel |
| `oxitone-signals` | waits for SIGINT, SIGTERM and SIGHUP | `slint::invoke_from_event_loop` |
| zbus (its executor and I/O threads) | the session bus: `Activate` from a later launch | `slint::invoke_from_event_loop` |
| `oxitone-tray-host` | blocks on `NameOwnerChanged` for the tray host | `slint::invoke_from_event_loop` |
| ksni (inside Slint's tray) | the StatusNotifierItem and its menu | Slint's own channel into the event loop |
| `oxitone-pw` | PipeWire main loop: registry, metadata, nodes, links | the command channel, an event callback |
| PipeWire data loop | the filter's real-time `process` callback | lock-free hand-over rings only |

Everything is event-driven. The main loop wakes only for PipeWire events and commands, the UI only for its own events, and the audio thread only for graph cycles. Nothing polls and nothing waits on a timer.

## Crates

```
oxitone-app ──► oxitone-pw ──► oxitone-core ──► oxitone-dsp
     └──────────────────────────────┘
```

- **`oxitone-dsp`** holds the pure DSP. It covers RBJ biquad design, the analytic response used for curves, the SIMD multichannel `BiquadBank`, the graphic EQ solver with band-interaction compensation, and the parametric EQ. It has no I/O, and its processing path never allocates.
- **`oxitone-core`** holds the host-independent model. It contains no PipeWire or UI code:
  - `ChannelLayout` and channel groups;
  - the `Processor` trait and `Chain`, and the lock-free `handover`;
  - the plugin model, its registry and the built-in plugins;
  - `ChainController`, which builds chains from the registry and the profile;
  - profiles, the store and the debounced `Saver`;
  - Equalizer APO import and export.
- **`oxitone-pw`** holds the PipeWire integration: the engine thread, the safe `DspFilter` wrapper over `pw_filter`, the registry model (`Graph`) and the output pipeline's reconciliation.
- **`oxitone-app`** is the binary: the Slint UI (`src/ui`, `ui/*.slint`), the curve renderer, the tray (`src/ui/shell.rs`), single-instance handling (`src/bus.rs`), the autostart entry (`src/autostart.rs`), and start-up and shutdown.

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
  → ChainController::build ── mailbox ──────►  DspFilter RtData::swap_latest
  ◄── rtrb ─────────────────────────────────   retire the old Chain
```

The mailbox holds at most one state: a newer one replaces an unread one, so a suspended device (whose process callback does not run) never makes updates pile up or get lost.

Each callback of the audio thread does the following:

1. Set FTZ/DAZ.
2. Adopt any queued chain.
3. Copy each input port into the corresponding output buffer.
4. Run the chain in place on the output buffers. This is skipped while the graph rate differs from the chain's rate, until the control side delivers a chain prepared for the new rate.

The callback takes no locks, does no logging, makes no system calls, never allocates or frees, and never drops the last reference to an `Arc`. Its per-cycle table of channel slices reuses one allocation.

## Plugin model

```
Registry (chain order) ── Plugin (object-safe)
                            ├─ info(): id, name, settings_version
                            ├─ default_settings() / decode_settings(version, json)
                            └─ instantiate(rate, layout, initial) → (Processor, PluginControl)

BiquadPlugin (typed) ──Biquad<P>──► Plugin
   Settings (serde), Designer (per rate), stages(designer, settings)
```

- **Control side.** `Plugin` describes a plugin and is stateless. `instantiate` creates, for one prepared chain, the real-time `Processor` and a `PluginControl` whose `apply` turns settings into processor state and hands it over. Native EQs implement `BiquadPlugin`, which needs only a settings type, a designer built once per sample rate, and a function from settings to biquad stages.
- **Real-time side.** A `Processor` has `prepare(sample_rate, max_frames, layout)` and `process(&mut [&mut [f32]])`. Biquad plugins use `BankProcessor`. An LV2 or C-library plugin wraps its instance behind the same trait and implements `Plugin` directly, so the chain and host stay unchanged.
- **Adding a plugin:** implement it in `oxitone-core/src/plugins/`, then add one line to `register_builtin`. Its UI is a view in `oxitone-app/ui/plugins/` plus a `PluginUi` binding in `oxitone-app/src/ui/plugins/`, registered with one line each in `views.slint`, `globals.slint` and `plugins/mod.rs` (see the UI section).
- **Curves.** `Plugin::response(rate)` optionally returns a `ResponseModel` that turns settings into biquad stages for drawing. `Biquad<P>` provides it for every biquad plugin.
- **Bypass** hands a bank an empty state. The bank crossfades to it and then skips processing.

## Channel groups and profiles

- **Groups.** A profile's grouping is `linked` (`all`), `roles` (`front`, `center`, `lfe`, `surround`, `rear`, `other`) or `individual` (position names such as `FL` or `AUX3`). Settings are keyed by group name, not channel index, and a group without settings falls back to the broader groups that contain it, then to the plugin's defaults. So a profile written for one layout works on any other.
- **Profiles.** Each profile is a JSON file under `$XDG_CONFIG_HOME/oxitone/profiles/{output,input}/<name>.json`, with app state in `state.json`. Each plugin's section sits under its stable id, with its own `settings_version`. `profile::migrate` upgrades older schemas. Unknown or undecodable sections and unknown fields are written back unchanged.
- **Controller.** `ChainController` owns the active profile. It builds each chain already in the profile's state, and on a profile change it applies new settings only to plugins whose effective per-group settings changed. Each distinct group is computed once, not once per channel.
- **Saving.** `Saver` runs a writer thread. Snapshots are coalesced per file and written atomically (temporary file, fsync, rename, directory fsync) after a quiet period, capped at a maximum delay. While nothing is pending the thread blocks with no deadline. Renames and deletes run on the same thread after pending writes.
- **Built-ins.** Flat, Music, Movie, Game and Voice are written once, when a pipeline's profile directory is first created; from then on they are ordinary profiles.
- **Equalizer APO.** `apo::import` and `apo::export` convert between `ParametricEQ.txt` and parametric EQ settings. Skipped lines come back as warnings.

## UI

```
Slint callbacks ──► App (main thread)
                     ├─ Model: AppState, active profile, layout, groups, selected group
                     ├─ PluginUi bindings ──Editor──► App::edit_plugin
                     │                                  ├─ Profile::set_group_settings
                     │                                  ├─ EngineHandle::set_profile ──► PipeWire thread
                     │                                  ├─ Saver::save_profile (debounced)
                     │                                  └─ CurveSet::update(plugin) → render → Curves.image
                     ├─ engine events ◄── invoke_from_event_loop ◄── PipeWire thread
                     │   OutputDevice (target + layout), Devices, SampleRate, Stopped
                     ├─ Tray (SystemTrayIcon) ◄── pushes ── window state, pipeline, profiles
                     │        └── menu and clicks ──► the same App actions as the window
                     └─ Activate, tray host ◄── invoke_from_event_loop ◄── zbus threads
```

- **Host and plugins.** The host (`ui/main.slint`, `src/ui/mod.rs`) shows the pipeline switch, the device and profile selectors, the plugin list from the registry with bypass switches, and the channel-group selector. Plugin views (`ui/plugins/`) talk to their Rust bindings through their own globals and edit settings only through an `Editor`. The selected plugin's view is chosen by plugin id in `views.slint`.
- **Channel groups** come from the current device's layout: switching the grouping calls `Profile::set_grouping`, and the group selector chooses which group's settings the views edit. Until the engine reports a layout, edits go to the linked group.
- **Profiles.** Switching loads the profile through `Saver::with_store`, after pending writes. Create, rename, duplicate and delete run there too and re-read the list. The active profile, the device choice, the pipeline switch and the window size are kept in `state.json`.
- **Curves.** `CurveSet` keeps one dB array per plugin, evaluated at one frequency per pixel column, and re-evaluates only the edited plugin. `CurveRenderer` draws the selected plugin's curve, filled to 0 dB, over the combined curve of the plugins that are not bypassed, with tiny-skia into one of two reused `SharedPixelBuffer`s. Slint draws the grid, labels and band handles on top, using the same axis mapping (`Curves` global, `curves::x_for` and `y_for`).
- **Rendering** happens only when a shown property changes. The view reports its physical size through `Curves.resized`, and the image is redrawn on edits, profile or group changes, rate changes and resizes. Nothing polls.
- **Window and tray** (`src/ui/shell.rs`, D44–D46):
  - The event loop runs until it is quit, so closing the window only hides it (no taskbar entry) and audio keeps being processed. A hidden window renders nothing. The geometry is saved whenever the window hides.
  - The tray is a separate Slint component without shared globals. The app pushes the window state, the pipeline switch and the profile list to it wherever it pushes them to the window, and the tray's menu calls the same `App` actions as the window, so both always agree.
  - The tray icon is registered only while a StatusNotifierWatcher owns its bus name.
- **Single instance** (`src/bus.rs`, D47). At start-up, after the signals are blocked, the app claims `io.github.oxitone.OxiTone` on the session bus. If another instance owns it, the app calls its `Activate` (unless started with `--hidden`) and exits before touching profiles or the graph.
- **Settings.** A popup from the header holds the Appearance choice (D50), the autostart switch (`src/autostart.rs`, D48) and Quit.
- **Shutdown.** Quit from the tray or the settings, or a termination signal through the signal thread, ends the event loop. The geometry is saved if the window is still shown, the app drops (the saver writes what is pending), the engine tears down the graph, and the bus name is released last.

## PipeWire graph (output pipeline)

```
apps ──► oxitone_output (support.null-audio-sink, audio.position = device layout)
              │ monitor_*
              ▼
         oxitone_output_chain (pw_filter, N in / N out DSP ports, RT_PROCESS,
              │                ProcessLatency 0, node.passive)
              ▼
         target device (default sink, or the last real device)
```

**Reconciliation.** Registry and metadata callbacks only record changes and call `Scheduler::request`. That call sends one core `sync`. When the server answers it, every event queued before it has been handled, and `OutputPipeline::reconcile` runs once against a consistent snapshot. Reconciliation is idempotent: it derives the desired graph and creates or removes only what differs. So startup, ports appearing one by one, unplugging, default changes and layout changes all take the same path. The first reconciliation waits until the default metadata's initial properties have arrived.

**Following the default device.** OxiTone makes its sink the configured default (`default.configured.audio.sink`) so that applications play to it:

- When `default.audio.sink` names a real device, that device becomes the target, and OxiTone takes the default back.
- While OxiTone's own sink is the default, the last real device stays the target. If that device disappears, the highest-`priority.session` device takes over.
- On quit, the configured default is handed back to the target device.

OxiTone's own nodes (prefix `oxitone_`) are never targets, so feedback loops cannot form.

**Device choice and on/off.** A device chosen in the app (`Command::SetDevice`) is the target while it exists; otherwise the rules above apply. The engine reports the selectable devices (`Event::Devices`) and the target with its layout once its ports are known (`Event::OutputDevice`). Turning the pipeline off (`Command::SetEnabled`) hands the configured default to the target and removes the filter and sink step by step; turning it on recreates them, and the default is taken back once the whole path to the device is linked.

**Layout changes.** When the target's playback-port layout changes, OxiTone retires its nodes step by step, each step waiting for the registry to confirm the previous one: unlink, destroy the filter, destroy the sink. It then recreates them with the new layout. The virtual sink is recreated only when the positions actually differ. The new sink keeps the same node name and stays the default, so WirePlumber moves playing streams onto it; this was verified with a stream playing across a stereo → 7.1 switch.

**Object ownership.** Every object OxiTone creates is held as a proxy, and dropping the proxy is the only way it is destroyed. `pw_proxy_destroy` already sends `core.destroy`, so destroying the object any other way as well would destroy it twice.

**Sample rate.** The process callback publishes the graph rate in an atomic. A rate change renegotiates the graph, which changes the filter's state; that triggers a reconciliation, which builds a chain for the new rate off the audio thread. Until the new chain arrives, audio passes through unfiltered. This was verified with `clock.force-rate` 96000 and back to 48000. The quantum needs no handling, because the bank processes any block length in fixed 64-frame chunks without scratch allocation.

**Shutdown** runs in three stages, each confirmed by a server round-trip: restore the default and unlink, destroy the filter, destroy the sink, then quit. If the connection to the server is lost, the loop quits immediately.
