# Architecture

OxiTone is one process that owns both its PipeWire graph objects and its UI. It has no daemon. The process runs three kinds of threads:

| Thread | Runs | Talks to others through |
|---|---|---|
| Main (Slint, from M4) | UI, tray, profiles, coefficient computation | `pipewire::channel` (commands), `slint::invoke_from_event_loop` (events) |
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
- **`oxitone-app`** is the binary. Until M4 it runs headless: it loads the active output profile, handles signals with `sigwait`, and reloads the profile on SIGUSR1. The Slint UI, tray and single-instance handling arrive in M4 and M5.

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
- **Adding a plugin:** implement it in `oxitone-core/src/plugins/`, then add one line to `register_builtin`. The plugin's UI component arrives with M4.
- **Bypass** hands a bank an empty state. The bank crossfades to it and then skips processing.

## Channel groups and profiles

- **Groups.** A profile's grouping is `linked` (`all`), `roles` (`front`, `center`, `lfe`, `surround`, `rear`, `other`) or `individual` (position names such as `FL` or `AUX3`). Settings are keyed by group name, not channel index, and a group without settings falls back to the broader groups that contain it, then to the plugin's defaults. So a profile written for one layout works on any other.
- **Profiles.** Each profile is a JSON file under `$XDG_CONFIG_HOME/oxitone/profiles/{output,input}/<name>.json`, with app state in `state.json`. Each plugin's section sits under its stable id, with its own `settings_version`. `profile::migrate` upgrades older schemas. Unknown or undecodable sections and unknown fields are written back unchanged.
- **Controller.** `ChainController` owns the active profile. It builds each chain already in the profile's state, and on a profile change it applies new settings only to plugins whose effective per-group settings changed. Each distinct group is computed once, not once per channel.
- **Saving.** `Saver` runs a writer thread. Snapshots are coalesced per file and written atomically (temporary file, fsync, rename, directory fsync) after a quiet period, capped at a maximum delay. While nothing is pending the thread blocks with no deadline. Renames and deletes run on the same thread after pending writes.
- **Built-ins.** Flat, Music, Movie, Game and Voice are written once, when a pipeline's profile directory is first created; from then on they are ordinary profiles.
- **Equalizer APO.** `apo::import` and `apo::export` convert between `ParametricEQ.txt` and parametric EQ settings. Skipped lines come back as warnings.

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

**Layout changes.** When the target's playback-port layout changes, OxiTone retires its nodes step by step, each step waiting for the registry to confirm the previous one: unlink, destroy the filter, destroy the sink. It then recreates them with the new layout. The virtual sink is recreated only when the positions actually differ. The new sink keeps the same node name and stays the default, so WirePlumber moves playing streams onto it; this was verified with a stream playing across a stereo → 7.1 switch.

**Object ownership.** Every object OxiTone creates is held as a proxy, and dropping the proxy is the only way it is destroyed. `pw_proxy_destroy` already sends `core.destroy`, so destroying the object any other way as well would destroy it twice.

**Sample rate.** The process callback publishes the graph rate in an atomic. A rate change renegotiates the graph, which changes the filter's state; that triggers a reconciliation, which builds a chain for the new rate off the audio thread. Until the new chain arrives, audio passes through unfiltered. This was verified with `clock.force-rate` 96000 and back to 48000. The quantum needs no handling, because the bank processes any block length in fixed 64-frame chunks without scratch allocation.

**Shutdown** runs in three stages, each confirmed by a server round-trip: restore the default and unlink, destroy the filter, destroy the sink, then quit. If the connection to the server is lost, the loop quits immediately.
