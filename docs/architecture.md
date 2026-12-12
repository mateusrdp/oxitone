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
- **`oxitone-core`** holds the host-independent model: `ChannelLayout`, the `Processor` trait, `Chain` and the lock-free `handover`. Plugins, channel groups and profiles arrive here in M3. It contains no PipeWire or UI code.
- **`oxitone-pw`** holds the PipeWire integration: the engine thread, the safe `DspFilter` wrapper over `pw_filter`, the registry model (`Graph`) and the output pipeline's reconciliation.
- **`oxitone-app`** is the binary. In M2 it runs headless and handles termination signals with `sigwait`. The Slint UI, tray and single-instance handling arrive in M4 and M5.

## Real-time data flow

```
control side                                   audio thread (pw data loop)
────────────                                   ───────────────────────────
settings change
  → coefficients (GraphicDesigner / Parametric)
  → BankData::new (allocates, packs lanes)
  → StateSender::send ── rtrb ──────────────►  BankProcessor: begin_transition
                                               10 ms crossfade old → new
  StateSender::collect ◄── rtrb ────────────   retire old BankData (no free here)
  (drops it)

rate or layout change
  → build a new Chain ── rtrb ──────────────►  DspFilter RtData::swap_latest
  ◄── rtrb ─────────────────────────────────   retire the old Chain
```

Each callback of the audio thread does the following:

1. Set FTZ/DAZ.
2. Adopt any queued chain.
3. Copy each input port into the corresponding output buffer.
4. Run the chain in place on the output buffers. This is skipped while the graph rate differs from the chain's rate, until the control side delivers a chain prepared for the new rate.

The callback takes no locks, does no logging, makes no system calls, never allocates or frees, and never drops the last reference to an `Arc`. Its per-cycle table of channel slices reuses one allocation.

## Plugin model (target for M3)

- The **control side** of a plugin holds a stable `id`, a display name, a settings version, serde settings, a UI description, and a function from settings, sample rate and layout to processor state.
- The **real-time side** is a `Processor`, with `prepare(sample_rate, max_frames, layout)` and `process(&mut [&mut [f32]])`. A native plugin is a `BankProcessor` or its own type. An LV2 or C-library plugin would wrap its instance behind the same trait, so the chain and host stay unchanged.
- **Persistence:** each plugin serialises its own section under its id. Unknown sections are preserved.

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
