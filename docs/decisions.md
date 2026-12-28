# Decisions

Each entry records the decision, the alternatives considered and the reason.

## D1: native Rust biquads, not LSP LV2 equalizers
- **Decision:** write the equalizer DSP natively in Rust (`oxitone-dsp`).
- **Alternatives:** host the LSP equalizer LV2 plugins.
- **Reason:** LSP's equalizers exist only in mono, stereo, LR and MS variants and cap at 32 bands. OxiTone needs arbitrary channel counts, per-group settings and an unlimited number of parametric bands. A biquad cascade is small, well understood and easy to make SIMD-parallel across channels. The plugin interface still allows LV2-backed plugins later.

## D2: development environment differs from the target
- **Decision:** develop and verify in the available container (Ubuntu 24.04, PipeWire 1.0.5, Rust 1.97 from rustup), coding only against PipeWire APIs present since 1.0. CI runs on `debian:sid`.
- **Alternatives:** none in this session; there was no Debian sid host and no network access to static.rust-lang.org, so `rustup update` could not run here.
- **Reason:** Debian sid ships a newer PipeWire. Code written against the 1.0 API runs on it unchanged, and CI checks the build on sid.

## D3: transposed direct form II with f64 coefficients and state
- **Decision:** TDF-II sections with f64 coefficients and state. Audio stays f32 at the boundaries.
- **Alternatives:** f32 TDF-II; direct form I; f64 × 8 lanes.
- **Reason:** TDF-II needs two state variables per section and has good numerical behaviour in floating point. f64 removes the coefficient-quantisation and noise problems of low-frequency, high-Q sections, where the poles sit close to z = 1 (`low_frequency_high_q_stays_accurate` checks 20 Hz at Q 10 to 0.05 dB). Benchmarks (`docs/performance.md`) show f64 × 4 is faster than f32 × 8 at stereo and about 15% slower at 32 channels, a negligible cost.

## D4: SIMD across channels with runtime dispatch
- **Decision:** process channels in lane blocks (4 × f64). Code is written as fixed-size array loops, which LLVM vectorises, inside `multiversion` functions (AVX2+FMA, AVX, SSE4.1, NEON, with a scalar fallback).
- **Alternatives:** `std::simd` (nightly only); the `wide` crate (selects instructions at compile time, so it cannot dispatch at runtime); hand-written intrinsics; `target-cpu=native`.
- **Reason:** portable binaries with no unsafe SIMD code, and the same source serves every target.

## D5: stage-major processing over transposed chunks
- **Decision:** transpose 64-frame chunks of each lane block into an interleaved scratch buffer on the stack, run the stages over the chunk, then transpose back.
- **Alternatives:** sample-major (all stages per frame, gathering from channel slices each time).
- **Reason:** coefficients and state stay in registers for a whole chunk, and two scratch buffers (2 × 2 KiB) stay in L1.

## D6: crossfade on coefficient changes
- **Decision:** a new coefficient set crossfades linearly over 10 ms against the old one. Filter state carries over when a lane block's stage layout is unchanged. While a crossfade runs, the next update waits.
- **Alternatives:** per-sample coefficient interpolation.
- **Reason:** interpolating TDF-II coefficients is not guaranteed stable for large jumps (bands appearing or disappearing, type changes), and band activation changes the stage count, which interpolation cannot express. The crossfade doubles the cost only during the 10 ms fade. The unit test bounds the sample-to-sample step during a +24 dB jump. **Open:** a listening test on real hardware is still pending.

## D7: interleave four stages per frame loop
- **Decision:** `run_stages` runs stages in groups of four inside one frame loop.
- **Alternatives:** one loop per stage.
- **Reason:** each stage's recurrence is a chain of dependent FMAs, so it is bound by latency. Four independent recurrences per loop let the CPU overlap them: the full chain ran 1.8 to 2.2× faster in the per-quantum test.

## D8: graphic EQ band-interaction compensation
- **Decision:** use the interaction-matrix method (Välimäki & Liski 2017) with a 17 dB prototype gain and a weighted least-squares fit at the band centres (weight 1) and midpoints (weight 0.1). A small ridge term (1e-3) is added, then up to 6 fixed-Jacobian refinement steps on the true response. Band filters are bells with a digital bandwidth of 0.44 octaves (cookbook bandwidth form, which compensates bilinear cramping near Nyquist). Bands above 0.465·fs are dropped.
- **Alternatives:** a plain square solve at the centres; a fixed Q (4.32 or 2.5); a wider bandwidth.
- **Reason:** measured by `sweep_parameters`. At 0.44 octaves, random sliders in ±12 dB land within 0.01 dB of their targets at every centre, and smooth curves ripple at most 0.9 dB between centres. At 1/3 octave the ripple was 2.1 dB, and at 0.5 octave jagged settings missed by 2.1 dB at the centres. A fixed Q gave up to 9 dB of error above 10 kHz from cramping. Solving takes about 80 µs on the control side.

## D9: preamp folded into the first stage
- **Decision:** fold each plugin's preamp into the first active stage's numerator, or use a single gain stage if no band is active. Identity stages (0 dB bells and shelves) are never sent to the audio thread, and a bank with no stages is skipped entirely.
- **Reason:** unity and preamp gain then cost nothing at runtime.

## D10: parametric solo semantics
- **Decision:** solo applies among enabled bands. If any enabled band is soloed, only the enabled soloed bands are audible.
- **Reason:** this matches common EQ behaviour, and a disabled band never becomes audible by surprise.

## D11: lock-free hand-over through a latest-value mailbox and a return ring
- **Decision:** control → audio state travels as `Box<T>` through a single-slot mailbox (an `AtomicPtr` swapped by both sides). A newer state replaces one the audio thread has not taken yet, and the replaced one is freed on the control side. State the audio thread replaces goes back through an `rtrb` SPSC ring, which the control side empties on every send. The audio thread takes new state only when the ring has room.
- **Alternatives:** an `rtrb` queue in both directions (the M2 design); `triple_buffer` (needs `Clone` state and keeps three copies); an `ArcSwap`-style pointer (the audio thread could drop the last reference); a mutex with `try_lock`.
- **Reason:** wait-free in both directions, and the audio thread never frees memory. With a queue, updates piled up while the device was suspended (the passive filter, D16, runs no process callbacks), and the fifth change was lost. With the mailbox, sending never fails and only the latest state matters. *(Amended in M3.)*

## D12: one `pw_filter` per pipeline, through a thin unsafe wrapper
- **Decision:** `DspFilter` wraps `pw_filter` directly through `pipewire-sys`. It registers two listeners with separate user data: state events on the main loop touch only `StatusData`, and `process` on the data loop touches only `RtData`. The filter is created with `RT_PROCESS`, MAP_BUFFERS DSP ports and ProcessLatency 0.
- **Alternatives:** `pw_stream` pairs (two nodes and two negotiations per pipeline); waiting for a safe API in pipewire-rs.
- **Reason:** one node per pipeline with N in/out ports is negotiated and scheduled once per cycle, shows as one box in graph tools, and keeps all unsafe FFI in one module.

## D13: graph changes coalesced by core sync, then reconciled idempotently
- **Decision:** callbacks record changes and request a `core.sync`. The reply triggers a single reconciliation that diffs the desired graph against the objects OxiTone owns.
- **Alternatives:** reacting to each event imperatively; a debounce timer.
- **Reason:** no timers, a consistent snapshot, and every situation (startup, hotplug, default change, layout change) takes one code path.

## D14: OxiTone's sink becomes the configured default; the target follows real-device defaults
- **Decision:** set `default.configured.audio.sink` to `oxitone_output`. When `default.audio.sink` names a real device (because the user picked one in system settings), make it the target and take the default back. On quit, hand the configured default to the target device.
- **Alternatives:** move each stream with `target.object` metadata; never touch the default.
- **Reason:** apps reach the virtual sink without per-stream bookkeeping, and "follow system default" keeps working because the user's selection is reinterpreted as the output device. A device chosen inside the app sets the target explicitly instead (D36).

## D15: destroy owned objects only by dropping their proxy
- **Decision:** every object OxiTone creates (virtual sink, links) is destroyed only by dropping its proxy. The filter is destroyed only by `pw_filter_destroy`. Nodes are retired step by step, each step confirmed by the registry: unlink, filter, sink.
- **Alternatives:** `Core::destroy_object` or `Registry::destroy_global` before dropping.
- **Reason:** `pw_proxy_destroy` already sends `core.destroy`. The earlier version destroyed objects explicitly and then dropped the proxy, which destroyed them twice. PipeWire 1.0.5 answered with "unknown resource" errors and, intermittently, aborted the daemon with heap corruption in `pw_global_destroy`; the abort reproduced in 4 of 5 runs that switched devices while a stream played. With single destruction and the confirmed ordering, 21 further cycles (8 device switches mid-stream, 8 plain start/quit, 5 more switches) ran clean, with no errors. The ordering also guarantees OxiTone never holds a proxy for a link the server removed together with its node.

## D16: passive filter node
- **Decision:** set `node.passive = true` on the filter.
- **Reason:** without it the filter kept the device running with no application playing. With it, the sink, filter and device suspend when idle and resume on playback (verified).

## D17: rate changes detected through filter state changes
- **Decision:** the process callback stores the graph rate in an atomic. Reconciliation, triggered among other things by filter state changes, rebuilds the chain when the rate differs. Until the new chain arrives the callback passes audio through.
- **Alternatives:** notifying the main loop from the audio thread with `pw_loop_invoke` (an eventfd write, which is a system call on the audio thread).
- **Reason:** keeps the callback free of system calls. A rate change renegotiates the graph, which always changed the filter's state in testing (`clock.force-rate` 96000 → 0). **Open:** confirm on hardware with automatic rate switching (`default.clock.allowed-rates`).

## D18: signals through `sigwait`
- **Decision:** block SIGINT, SIGTERM and SIGHUP before spawning threads, and wait for them synchronously on the main thread (`libc`).
- **Alternatives:** the `signal-hook` or `ctrlc` crates; PipeWire's signal sources on the PipeWire thread.
- **Reason:** no async handlers and no polling, plus one small dependency (`libc`, already present transitively). With PipeWire's signal sources, other threads could still receive the signal.

## D19: application id
- **Decision:** the desktop entry uses the id `io.github.oxitone.OxiTone`. The repository is `github.com/mateusrdp/oxitone`.
- **Open:** whether to change the id to match the repository owner (`io.github.mateusrdp.OxiTone`). This is cheap now and harder after packaging (M7).

## D20: branch model
- **Decision:** work happens in feature branches off `develop`, merged back into `develop` by PR (squash or rebase). `develop` is the default branch. At milestones, a PR from `develop` into `main` is merged with a merge commit, and releases are built from `main`. `scripts/create-github-repo.sh` applies these rulesets:
  - `develop`: no deletion, no force-push, linear history and CI must pass. Admins may bypass.
  - `main`: no deletion, no force-push, changes only through PRs, merge commits only and CI must pass. Nobody may bypass.
  - `v*` tags: cannot be deleted or moved. Admins may bypass.
- **Alternatives:** squash or rebase merges into `main`; fast-forwarding `main` with a direct push; an admin bypass on `main`.
- **Reason:** squash and rebase merges create new commits, so `main` would no longer share history with `develop`, and later release PRs would replay old changes. Merge commits keep `develop` an ancestor of `main`, and the linear-history rule keeps merge commits out of `develop`. Claude works through the repository owner's account, so an admin bypass on `main` would also let its pushes skip the protection.

## D21: releases and the apt repository *(what is built and published: superseded by D62)*
- **Decision:** a manually started `Release` workflow, on `main` only. The version comes from the git tags (`packaging/next-version.sh`: patch, minor, major or a custom version). The workflow then:
  1. builds the `.deb` with cargo-deb in a `debian:sid` container;
  2. creates the tag and a GitHub release with the package;
  3. rebuilds a signed apt repository from every final release (`packaging/build-apt-repo.sh`) and deploys it to GitHub Pages.
- **Alternatives:** committing version bumps to `main`, which needs write access to a branch nobody may push to; a `gh-pages` branch holding the pool, which is extra state; an unsigned repository with `[trusted=yes]`.
- **Reason:** `main` stays untouched by automation. The releases are the only state, so the site can always be rebuilt from them. apt verifies the repository's signature through `Signed-By`, which was tested locally, including rejection with the wrong key. Pre-releases go to the releases page but not to the apt repository. The version is stamped into `Cargo.toml` only inside the build, so `Cargo.toml` on the branches keeps a placeholder version.
- **Open:** packages are amd64 only. *(The desktop entry and icon are packaged since M4, now that the program has a window.)*

## D22: plugin model, an object-safe trait plus a typed biquad shortcut
- **Decision:** `Plugin` is object-safe: id, display name and settings version (`PluginInfo`); default settings; decoding with migration; and `instantiate(rate, layout, initial)`, which returns a `Processor` and a `PluginControl`. Native EQs implement the typed `BiquadPlugin` instead (a settings type, a per-rate designer and coefficient computation) and are registered through the `Biquad<P>` adapter. Settings are held typed in memory behind `dyn PluginSettings`, with a blanket implementation for every serde type. The `Registry` order is the chain order. The built-in plugins live in `oxitone-core::plugins`.
- **Alternatives:** settings kept as `serde_json::Value` and decoded on every change; a host that knows the concrete settings types; an enum of all plugins.
- **Reason:** adding a plugin means one module plus one line in `register_builtin`; the chain, persistence and controller never change. A plugin backed by LV2 or a C library implements `Plugin` directly, and its control sends whatever state its processor needs. Typed settings make change detection a cheap `PartialEq` and avoid re-parsing JSON on every slider move. A per-rate designer keeps expensive set-up (the graphic EQ's interaction matrix) out of the update path.

## D23: bypass crossfades to an empty bank
- **Decision:** bypassing a plugin hands its bank an empty stage list. The bank crossfades to it and then skips processing entirely.
- **Alternatives:** a bypass flag on the audio thread with its own ramp.
- **Reason:** it reuses the click-free crossfade (D6) and costs nothing while bypassed (D9). `switching_profiles_while_running_is_click_free` covers it, and fails with the crossfade disabled.

## D24: channel groups keyed by name, with fallbacks
- **Decision:** the grouping (`linked`, `roles` or `individual`) is stored per profile and shared by all plugins. Groups are keyed `all`, by role (`front`, `center`, `lfe`, `surround`, `rear`, `other`), or by position name (`FL`, `AUX3`). A group without settings uses the broader groups that contain it (`FL` → `front` → `all`), then the plugin's defaults. Switching the grouping seeds each new group with the settings its channels used until then; settings of other groupings are kept.
- **Alternatives:** groups keyed by channel index; a grouping per plugin.
- **Reason:** profiles do not depend on the device: a profile written for 7.1 still works on stereo or on a pro-audio interface. Splitting never changes the sound by itself, and each group then owns its settings. One grouping per profile keeps the UI simple (one group selector).

## D25: profile schema and preservation
- **Decision:** a profile is `{ "version": 1, "grouping", "plugins": { "<id>": { "settings_version", "bypass", "groups": { "<group>": settings } } } }`. `profile::migrate` upgrades older files one version at a time. v0 is the unversioned pre-release shape (one linked settings object per plugin), exercised by a fixture. Files with a newer schema version are refused, so they are never overwritten. A plugin section that fails to decode (for example a newer `settings_version`), sections of unknown plugins, and unknown top-level fields are kept verbatim and written back. Editing such a known plugin replaces its preserved section. Duplicating copies the file byte for byte.
- **Alternatives:** dropping what cannot be decoded; one file holding every profile.
- **Reason:** files stay readable and diffable, older OxiTone versions do not destroy settings written by newer ones, and new plugins only add sections.

## D26: built-in profiles are seeded once as ordinary files *(what the curves are and their preamp: superseded by D63)*
- **Decision:** Flat, Music, Movie, Game and Voice are written the first time a pipeline's profile directory is created. After that they are ordinary profiles that can be edited, renamed or deleted, and deleted ones stay deleted. They are graphic EQ curves (anchor points interpolated over log frequency), with the preamp set to cancel the largest boost. A missing or unreadable active profile falls back to an in-memory flat profile.
- **Alternatives:** read-only built-ins compiled into the binary, with "save as" to edit them.
- **Reason:** users can create, rename, duplicate and delete every profile in the same way, with no special cases in the UI. The preamp keeps every built-in from clipping at full scale.

## D27: atomic, durable writes; profile names are file names
- **Decision:** every write goes to a hidden `.<file>.tmp` in the same directory. It is fsynced, renamed over the target, and then the directory is fsynced. Profile names are used as file names, so they must be non-empty, at most 200 bytes, without `/`, control characters, a leading `.` or surrounding whitespace.
- **Alternatives:** an escaped or slugged file name with the display name stored inside the file.
- **Reason:** a crash or power loss leaves either the old or the new file, never a truncated one. Plain names keep the files easy to find and back up, which matches the requested layout (`<name>.json`). The fixed temporary name relies on the single writer of D28.

## D28: debounced saving on a writer thread with an event-armed deadline
- **Decision:** `Saver` owns a writer thread. Changes arrive as snapshots over a channel; the writer keeps the latest one per file and writes after a 500 ms quiet period, at most 5 s after the first unsaved change. While nothing is pending, the thread blocks on `recv()` with no deadline. File operations that must not race with pending saves (rename, delete, duplicate) run on the same thread through `with_store`, after everything pending has been written. Dropping the `Saver` writes what is pending.
- **Alternatives:** saving on every change; saving only at interaction boundaries (slider released, profile switched, quit); a periodic flush timer.
- **Reason:** a quiet period cannot be measured without a deadline, but this one exists only between a change and its write, so an idle app never wakes up. It is not polling and not a periodic timer. Fsync and serialisation stay off the UI and PipeWire threads. Ordering file operations behind pending writes means a late save cannot bring back a renamed or deleted profile. The 5 s cap keeps continuous editing from postponing a save indefinitely.

## D29: Equalizer APO import, where it differs from EasyEffects
- **Decision:** the parser follows EasyEffects' `equalizer_apo.cpp`: case-insensitive matching, filter numbers ignored, thousands separators in `Fc`, Q 2/3 for `LS`/`HS`, the shifted corner frequencies of the `6dB`/`12dB` shelves, and Q 100/3 for `NO`. It deviates in these ways:
  - Several `Preamp` lines add up, as in Equalizer APO.
  - A comma followed by anything other than groups of three digits is a decimal comma: `1,5` is 1.5, not 15.
  - `BW Oct` is converted to Q.
  - A Q given for `NO` or `AP` is used.
  - `LS`/`HS 12dB` use Q 1/√2.
  - `OFF` filters import as disabled bands.
  - Gain on gainless types is dropped.
  - Every skipped line or token is returned as a warning; `Channel:`, `GraphicEQ:` and other directives are reported, not applied.

  Export writes `PK/LSC/HSC/LPQ/HPQ/BP/NO/AP`, with Gain only for bell and shelves, disabled bands as `OFF`, and no solo.
- **Alternatives:** follow EasyEffects exactly; implement `Channel:` scoping by mapping it to groups.
- **Reason:** the deviations either match Equalizer APO itself or keep information that EasyEffects drops, and AutoEQ files parse identically either way. Silently ignoring a `Channel:` line would apply per-channel filters to every channel; reporting it lets the UI warn. `Channel:` scoping can map onto groups (D24) later.

## D30: profile changes go through the PipeWire thread
- **Decision:** `ChainController` (in `oxitone-core`) owns the active profile and the per-plugin controls of the current chain. The engine holds it inside `OutputPipeline`; `Command::SetProfile` hands it a new profile, and only plugins whose effective settings changed compute new state. Chains rebuilt for a rate change start in the profile's state, with no fade-in.
- **Alternatives:** computing coefficients on the UI thread and sending bank states to the engine.
- **Reason:** only the PipeWire thread knows the current rate and layout, and it needs the profile anyway to rebuild chains. Applying a profile costs 50–70 µs per distinct group (`docs/performance.md`), which is negligible on that thread. The audio thread still receives everything lock-free (D11).

## D31: SIGUSR1 reloads the active profile until the UI exists *(superseded by D34)*
- **Decision:** the headless binary re-reads `state.json` and the active output profile on SIGUSR1. SIGHUP still quits.
- **Alternatives:** repurpose SIGHUP (the daemon convention); a command-line client.
- **Reason:** it makes profile switching on a running pipeline usable and testable before M4, with no extra code paths. SIGHUP is what a closing terminal sends, so it must keep removing OxiTone's nodes. The UI will replace this.

## D32: configuration directory resolved by the app
- **Decision:** `oxitone-app` resolves `$XDG_CONFIG_HOME/oxitone` (default `~/.config/oxitone`) with the `directories` crate. `oxitone-core` takes the root as a path.
- **Reason:** core stays free of environment lookups and fully testable with temporary directories.

## D33: Slint 1.19 with its default features and the Fluent style
- **Decision:** use Slint 1.19 with its default features (winit with the FemtoVG OpenGL renderer and the software renderer as fallback, accessibility, system tray) and the Fluent style, which follows the desktop's light or dark scheme. Only `oxitone-app` requires Rust 1.95, which Slint needs; the library crates keep the workspace minimum of 1.85.
- **Alternatives:** trimming features to winit and FemtoVG only; the Qt backend; raising the workspace minimum.
- **Reason:** the defaults add no build dependencies beyond fontconfig (X11, Wayland, xkbcommon and OpenGL are loaded at runtime, as `ldd` confirms), and M5 needs the system tray. Raising the workspace minimum would switch on lints for let-chains across code the UI does not touch.

## D34: threads and event delivery in the app
- **Decision:** Slint owns the main thread. The PipeWire engine keeps its thread and delivers events with `slint::invoke_from_event_loop`. The UI state (`App`) lives in a thread-local slot on the Slint thread, which those closures (they must be `Send`) use to reach it; UI callbacks hold weak references to it. A dedicated thread waits for SIGINT, SIGTERM or SIGHUP with `sigwait` (D18) and quits the event loop the same way. After the loop ends, the window geometry is saved, the saver writes everything pending, and the engine shuts down. SIGUSR1 is gone: the UI switches profiles (supersedes D31).
- **Alternatives:** an `mpsc` channel drained by the UI on a timer (polling); `Rc` state captured in closures (not `Send`); keeping the signal wait on the main thread (Slint needs it).
- **Reason:** no polling and no timers. The UI wakes only for events. Weak references in callbacks let the app drop, and with it the saver, as soon as the loop ends.

## D35: the UI owns the edited profile
- **Decision:** the UI holds the active profile and the application state. Every edit updates the profile, then sends the whole profile with `EngineHandle::set_profile` and schedules saving it with `Saver::save_profile`. `ChainController` applies only the plugins whose effective settings changed (D30). Loading a profile, and creating, renaming, duplicating and deleting one, run through `Saver::with_store`, so pending writes of that profile reach the disk first.
- **Alternatives:** sending per-parameter commands to the engine; loading profiles directly on the UI thread.
- **Reason:** one code path for every kind of edit (sliders, curve, import, profile switch). A profile clone costs a few microseconds, far less than computing coefficients. Loading directly could read a profile while its latest edits still wait in the saver.

## D36: device selection *(what to follow: D70)*
- **Decision:** the device selector offers "Follow system default" and every real sink (OxiTone's own nodes are never listed). Choosing a device pins the target (`Command::SetDevice`), stored as its node name in `state.json`. While a pinned device is missing, the pipeline follows the default as in D14 and the selector shows the device as "(not connected)"; it returns to the device when it reappears.
- **Alternatives:** dropping the pin when the device disappears; moving streams with `target.object`.
- **Reason:** unplugging a USB DAC should not lose the user's choice, and audio keeps playing on another device meanwhile.

## D37: turning a pipeline off removes OxiTone from the path
- **Decision:** the pipeline switch (`Command::SetEnabled`) hands the configured default back to the target device, then removes the filter and the virtual sink in the confirmed steps used for layout changes (D15). Turning it on recreates them. The default is taken back only once every link of the path to the device exists in the registry, so WirePlumber moves streams to a sink that already reaches the device.
- **Alternatives:** bypassing every plugin while keeping the nodes.
- **Reason:** "off" then means audio plays straight to the device, with no OxiTone node in between. Verified live: a stream playing throughout measured +12 dB (a +12 dB band) → 0 dB (off) → +12 dB (on).
- **Learning:** a recording stream with `stream.capture.sink=true` targeted at the device is moved by WirePlumber along with the default, so it ends up on OxiTone's monitor and measures the unprocessed signal. Measurements need `node.dont-reconnect=true`.

## D38: plugin views
- **Decision:** each plugin's UI is a Slint view (`ui/plugins/<id>.slint`) with its own global, plus a Rust binding implementing `PluginUi` (`bind`, `show`, `edited`). Bindings edit settings only through an `Editor`, which applies the change to the selected channel group, the running chain, the saved profile and the curve. The host's plugin list, persistence and curves come from the registry. A new plugin's UI needs its view, its binding, and one line each in `ui/plugins/views.slint`, `ui/plugins/globals.slint` and `src/ui/plugins/mod.rs`; the host never changes. A plugin without a view shows a placeholder.
- **Alternatives:** loading views at runtime with `slint-interpreter`; generating the dispatch in `build.rs`.
- **Reason:** compiled views keep Slint's type checking and performance. The three registration lines are explicit and sit with the plugin views, not in the host.

## D39: curves drawn with tiny-skia into a pixel buffer
- **Decision:** curves are evaluated analytically at one frequency per pixel column (10 Hz to 22 kHz, log axis, ±24 dB) through an optional `Plugin::response`, which returns a `ResponseModel` built once per sample rate. They are drawn with tiny-skia into a `SharedPixelBuffer`. Only the edited plugin is re-evaluated; the combined curve is the sum of the plugins that are not bypassed. The grid and labels are static Slint items.
- **Alternatives:** a Slint `Path` built from the same points.
- **Reason:** measured through Slint's software renderer at 1920 × 400 px (`curve_redraw`), from an edit to finished pixels: tiny-skia 1.50 ms against 2.41 ms for `Path`. Building the path string alone cost 0.22 ms, and rasterising it 2.16 ms. The first tiny-skia version took 3.9 ms to draw. These changes brought it to 0.71 ms:
  - The grid moved to Slint (0.8 ms for semi-transparent rectangles in tiny-skia).
  - The two buffers are reused, and only the rows the previous frame touched are cleared (a fresh zeroed buffer cost 0.75 ms).
  - Polylines are simplified to within 0.25 px.
  - The combined curve is a 1 px hairline (a 1.25 px stroke cost 4× as much).
  - The fill under the curve is not anti-aliased.

## D40: two-way bindings for values pushed from Rust
- **Decision:** controls that show values pushed from Rust (sliders, table cells, check boxes, combo boxes) are bound two-way to the plugin's global or to model rows. Band rows are updated in place when the band count is unchanged.
- **Alternatives:** one-way bindings and replacing models on every push.
- **Reason:** in Slint, a user interaction assigns the property and removes a one-way binding, so later pushes (a profile switch) would not show. Replacing the band model while a curve handle is dragged would recreate the handle under the pointer.

## D41: editable curve interactions
- **Decision:** band handles sit at the band's frequency and its gain plus the preamp (gainless types at the preamp), so they ride on the curve. One touch area over the curve handles every gesture: press to select the nearest handle within 12 px, drag for frequency and gain (gain is ignored for gainless types), scroll for Q (×1.1 per step), double-click on empty space to add a bell, and right-click to select the band under the pointer and open the context menu (type, enabled, solo, delete). A focus scope nudges the selected band: arrows for frequency (1/12 octave, Shift 1/48) and gain (0.5 dB, Shift 0.1 dB), Page Up/Down for Q, Delete to remove it. The hit test is a pure callback implemented in Rust, because Slint functions cannot loop. Values are rounded to 4 significant digits for frequency, 0.1 dB and 3 significant digits for Q.
- **Reason:** the `ContextMenuArea` sits below the touch area and is opened by it with `show()`: when the menu area received the right-click itself, the band was not selected first and the menu acted on the previous selection.

## D42: file dialogs awaited on the UI event loop
- **Decision:** import and export use `rfd::AsyncFileDialog` awaited inside `slint::spawn_local`. rfd asks the XDG desktop portal and falls back to zenity, on a thread of its own. Import shows the importer's warnings above the band table.
- **Alternatives:** the blocking dialog on a thread of our own, with the result sent back through `invoke_from_event_loop`.
- **Reason:** awaiting the future on the event loop keeps the UI responsive, and the result is applied on the UI thread without making the editor `Send`. Verified under Xvfb with the zenity fallback: an AutoEQ file imported with warnings for its `Channel:` and `GraphicEQ:` lines, and the export matched the edited bands.

## D43: window geometry and the frame counter *(saving at exit superseded by D46)*
- **Decision:** the window size and maximized state are saved to `state.json` when the event loop ends; a maximized window keeps the size it returns to. With `RUST_LOG=oxitone::render=debug` every rendered frame is logged through Slint's rendering notifier, which the FemtoVG renderer supports. The software renderer has no notifier.
- **Reason:** saving on resize would need resize events or a timer; saving at exit is enough. The frame log shows the M4 acceptance criterion directly. Under Xvfb it showed 7 frames at start-up and none while idle, and none while the window was unmapped, even as device events arrived.

## D44: the tray is Slint's `SystemTrayIcon`
- **Decision:** the tray icon is a Slint `SystemTrayIcon` component (`Tray` in `ui/main.slint`). On Linux, Slint 1.19.1 implements it with `ksni` 0.3: a StatusNotifierItem with a `com.canonical.dbusmenu` menu, reactive to the properties it binds. The menu has Show/Hide window, a check item that turns the output pipeline on or off, an "Output profile" submenu with the active profile checked, and Quit. A left click (`Activate`) toggles the window. M6 added the same Input items (D55).
- **Alternatives:** `ksni` directly; the `tray-icon` crate.
- **Reason:** Slint's tray speaks the same protocol as `ksni`, which it uses underneath, and its menu is declared and kept up to date like the rest of the UI. Its gaps, and how they are handled:
  - It creates the item once and never retries if no StatusNotifierWatcher was on the bus then, as can happen at login. D45 covers this.
  - The icon must be a bitmap, so `ui/tray-icon.png` is rendered from the SVG (64 px).
  - The SNI `Id` is always `slint-tray`, and menus have check items but no radio items.

  None of these called for `ksni` directly. GNOME shows SNI items only with the AppIndicator extension, and plain X11 trays (XEmbed) are not supported; the README says so.

## D45: tray visibility and state come from Rust *(the no-tray fallback at start refined by D69)*
- **Decision:**
  - The tray's `visible` follows whether `org.kde.StatusNotifierWatcher` has an owner. The app asks once at start and then follows `NameOwnerChanged` on a thread blocked on the bus. Changes reach the UI through `invoke_from_event_loop`. `--hidden` with no tray shows the window, which could otherwise only come back by launching OxiTone again.
  - The tray shares no globals with the window, so the app pushes the window state, the pipeline switch and the profile list to it wherever it pushes them to the window. Profiles changed in the window (created, renamed, duplicated, deleted, switched) and the pipeline switch therefore show in the menu at once, and the other way round.
  - Activating a checkable menu item toggles its `checked` itself, which removes a one-way binding (D40). The pipeline item is therefore bound two-way, and the profile items are rebuilt after every pick, even when the profile did not change.
- **Alternatives:** binding `visible` to true and accepting a missing icon after a login race; polling for the watcher.
- **Reason:** with the icon hidden until a watcher exists, Slint creates the platform item when the watcher appears. Verified under Xvfb with a minimal watcher started after OxiTone. The menu then showed the right check marks after every change made from either side.

## D46: closing hides the window; minimising stays a normal minimise
- **Decision:**
  - The event loop runs until it is quit (`run_event_loop_until_quit`). Closing the window hides it with no taskbar entry, and audio keeps being processed. Quit comes from the tray, the settings popup or a signal.
  - The geometry is saved whenever the window hides, and at exit only if it is still shown.
  - Activation raises an already visible window through winit's `focus_window`, which needs Slint's `unstable-winit-030` feature; Slint has no raise call of its own.
  - Minimising is not turned into hiding. A minimised window keeps its taskbar entry and renders nothing; a tray click restores it.
- **Alternatives for minimise:**
  - Hide when Slint's `minimized` property turns true.
  - The same, plus the ICCCM withdraw (a synthetic `UnmapNotify` to the root, as `XWithdrawWindow` sends) through x11rb, because winit only unmaps.
- **Reason:** Wayland never tells a client that it was minimised, so it can't work there. On X11, unmapping an iconified window does nothing, so the window manager keeps listing it. With the withdraw added, 2 of 6 minimises under openbox still left the window iconic, depending on whether the withdraw overtook the window manager's own unmap. A window the window manager still lists but the app considers hidden is worse than a plain minimise.
- **Deviation:** the requirements asked for minimising to hide the window as well; this needs the user's agreement.

## D47: single instance through the session bus (zbus)
- **Decision:** the first instance owns `io.github.oxitone.OxiTone` on the session bus and serves `Activate` on `/io/github/oxitone/OxiTone` (interface `io.github.oxitone.OxiTone`). A later launch finds the name taken, calls `Activate` and exits; with `--hidden` it exits without calling. The name is requested without `AllowReplacement` and `ReplaceExisting`, which zbus sets by default and which let the second instance take the name over in the first test. zbus runs the method on its own thread, which reaches the UI through `invoke_from_event_loop`. Without a session bus, OxiTone runs without the check. The name is released last at shutdown, so a launch during shutdown does not start a second engine next to the first.
- **Alternatives:** an abstract Unix socket; `org.freedesktop.Application` with D-Bus activation (`DBusActivatable=true`).
- **Reason:**
  - zbus 5 is already built for Slint's tray, so it adds no crate.
  - The session bus is per user, and the tray needs it anyway.
  - An abstract socket name is shared by every user in a network namespace. It would need the uid in its name and a peer-credential check, and another user could still take the name first.
  - D-Bus activation needs a service file and a decided app id (D19). The method can move to `org.freedesktop.Application` when that is settled.
- **Measured:** a second launch shows the window and exits in 9 ms.

## D48: autostart entry and settings popup *(`Exec` from an AppImage: D60)*
- **Decision:**
  - A Settings button in the header opens a popup with "Start at login" and Quit. Without a tray, the popup also says how to get the window back.
  - The switch writes or removes `$XDG_CONFIG_HOME/autostart/io.github.oxitone.OxiTone.desktop`. Writing is atomic (`write_atomic`: temporary file, fsync, rename), and removal is a single `unlink`.
  - `Exec` is this executable's absolute path, quoted by the Desktop Entry rules, with `--hidden`. If the path can't be written there, `Exec` is plain `oxitone`.
  - The switch shows whether the entry exists and is not turned off by `Hidden=true` or `X-GNOME-Autostart-enabled=false`. That state is read at start and whenever the popup opens.
- **Alternatives:** `Exec=oxitone` from `PATH`; the XDG Background portal (`RequestBackground` with autostart).
- **Reason:**
  - An absolute path works for the `.deb` (`/usr/bin/oxitone`) and for a build run from the source tree alike.
  - The Background portal matters for sandboxed apps, and OxiTone is not sandboxed.
  - Reading the state again catches changes made by GNOME Tweaks or System Settings.
  - The write happens on the UI thread only when the switch is clicked, and the file is a few hundred bytes. `desktop-file-validate` accepts the entry.

## D49: the windowing app id matches the desktop entry
- **Decision:** the app calls `slint::set_xdg_app_id("io.github.oxitone.OxiTone")`, which sets the Wayland app id and the X11 `WM_CLASS` class. The desktop entry adds `StartupWMClass=io.github.oxitone.OxiTone`. The id itself stays as it is, because D19 is still open.
- **Reason:** docks and task switchers match windows to desktop entries by these, so the window gets the right icon and name. Verified under X11: `WM_CLASS = "", "io.github.oxitone.OxiTone"`.

## D50: Appearance setting (follow the desktop, light, dark)
- **Decision:** the settings popup has an Appearance choice: Follow system, Light or Dark. It sets `Palette.color-scheme`, which recolours the Fluent widgets and every colour the views take from `Palette`; `ColorScheme.unknown` follows the desktop again. The choice is stored as `color_scheme` (`system`, `light`, `dark`) in `state.json`, `system` by default, and applied before the window first shows. The curve panel keeps its own dark background in both schemes.
- **Alternatives:** relying on the desktop's scheme only.
- **Reason:** Fluent follows the desktop's preference, but only where Slint can read it (the XDG settings portal or the desktop's own settings). A forced choice gives a dark UI on desktops where that fails and lets users prefer one scheme regardless. The key is `color_scheme`, not `theme`, so it cannot clash with a future theme section (the store test keeps an unknown `theme` object).
- **Verified** under Xvfb: started with `dark` saved, the main window, the parametric view and the settings popup were dark from the first frame, and switching to Light in the popup recoloured the window at once and saved `light`. Following a real desktop's scheme is still to be checked on KDE and GNOME.

## D51: one pipeline implementation for output and input
- **Decision:** the output pipeline's code became `Pipeline` (`oxitone-pw/src/pipeline.rs`), shared by both pipelines. A static `Spec` per kind holds only what differs: node names and descriptions, the virtual node's media class, which nodes qualify as devices (`NodeInfo::is_device_for`), the default-device metadata keys, and which ports form the path (`Pipeline::desired_links`). Reconciliation, the device choice and fallback, layout handling, the confirmed unlink → filter → virtual node retirement, on/off, rate changes and the three teardown stages are the same code. The engine owns `Pipelines { output, input }`, reconciles both after every coalesced batch, and runs each teardown stage for both before confirming it. Commands and events carry `PipelineKind`.
- **Alternatives:** a second `InputPipeline` type; a trait with one implementation per direction.
- **Reason:** the two differ only in data and in which end of the filter the device sits, so a struct of constants plus one `match` on the kind in `desired_links` and `device_ports` covers it. Everything verified for the output in M2–M5 (D13–D17, D37) applies to the input without a second copy that could drift. The audio thread is untouched: each pipeline still has its own `DspFilter`, chain and hand-over.

## D52: the virtual source is a `support.null-audio-sink` with `media.class = Audio/Source/Virtual`
- **Decision:** "OxiTone Input" (`oxitone_input`) is created like the output's sink, through the `adapter` factory with `factory.name = support.null-audio-sink`, but with `media.class = Audio/Source/Virtual`, `audio.position` from the capture device, `node.virtual = true` and `monitor.channel-volumes = true`. The input chain links into its `input_*` ports; apps record from its `capture_*` ports, which PipeWire flags as monitor ports. The filter stays passive (D16).
- **Alternatives:** a `pw_stream` or a second filter as the source; the extra properties `monitor.passthrough`, `node.group`/`node.link-group` and `priority.session = 0`.
- **Reason:** it reuses the output's tested creation, layout and teardown path, and the session manager treats the node as an ordinary microphone. `monitor.channel-volumes` makes the source's own volume apply to what apps record. The link groups serve programs that route streams themselves, and OxiTone sets the default instead (D54). A passive filter keeps the capture device idle until an app records from OxiTone Input: turning the input pipeline on does not start the microphone. Verified: with nothing recording, the device, the chain and OxiTone Input were idle; an app recording from OxiTone Input started all three, and the +12 dB profile measured +12.00 dB.

## D53: input devices are sources only; feedback is impossible by construction
- **Decision:** the input pipeline accepts nodes of class `Audio/Source` or `Audio/Source/Virtual` whose name does not start with `oxitone_`; the output pipeline accepts `Audio/Sink` nodes with the same name rule. The selector, a device pinned in `state.json` and the default metadata all pass through this one predicate. Sink monitors are never offered, including real sinks' monitors. `Audio/Duplex` nodes are left out of both, as before.
- **Alternatives:** offering real sinks' monitors as input devices, to equalise what the computer plays for a recording; filtering by name suffix (`.monitor`).
- **Reason:** in PipeWire a monitor is a set of ports on the sink node, so requiring a source class excludes every monitor without guessing from names, and it is what guarantees that neither chain can be fed from OxiTone's other node. No reason strong enough for sink monitors came up: capturing playback is what the output pipeline already processes, and a user who wants it can create a loopback source, which then is an ordinary source. With these rules OxiTone's links form two separate chains (architecture: "Feedback loops are impossible by construction"). Verified live: setting the default source to `oxitone_output.monitor`, `speakers.monitor` and `mic.monitor`, writing `oxitone_output`/`oxitone_input` straight into the default metadata, and pinning `oxitone_output` or a sink as the input device and `oxitone_input` or a source as the output device never linked a monitor or an OxiTone node into a chain; `pw-link -l` showed the same two paths throughout.

## D54: OxiTone Input becomes the configured default source while on
- **Decision:** as for the output (D14, D37), a running input pipeline makes `oxitone_input` the configured default source once its whole path is linked, follows real-device defaults as its target, and hands the default back to the target when it is turned off or at quit. The hand-back at quit now happens only while OxiTone holds the default (for both pipelines), so a pipeline that is off never overwrites the user's choice. The input pipeline stays opt-in: `input.enabled` defaults to false in `state.json`.
- **Alternatives:** leaving the default alone, so users pick "OxiTone Input" in each app; moving recording streams with `target.object`.
- **Reason:** turning the input on is the user's explicit choice, so every app that records from the default (calls, browsers, recorders) should get the processed microphone, and the same mental model as the output applies. Taking the default rather than moving streams needs no per-stream bookkeeping, and WirePlumber moves existing recordings itself. Verified: a recording app followed OxiTone Input across layout changes, and turning the input off moved the default back to the device, which then measured the unprocessed level.

## D55: Input tab and tray items
- **Decision:**
  - The window's Output and Input tabs switch which pipeline the device selector, profile controls, plugin list, channel groups, curves and plugin views show and edit. The UI model keeps a `PipelineModel` per pipeline (profiles, active profile, layout and groups, devices and status, selected plugin and group, sample rate). The tab is not saved: the window opens on Output.
  - Plugin edits name a `Target` (pipeline and group). Normal edits target what the window shows; file dialogs pin the target before opening (`Editor::pinned`), and an edit for a group that no longer exists is dropped.
  - One `CurveSet` serves both tabs and is re-evaluated for the shown pipeline on a tab switch, at that pipeline's rate.
  - The tray has an Input check item and an "Input profile" submenu, kept in sync as in D45; they act on the input pipeline whatever the window shows.
- **Alternatives:** a `CurveSet` per pipeline; storing the tab in `state.json`.
- **Reason:** the per-pipeline model makes it impossible for one pipeline's events, rate or selection to change what the other shows. Re-evaluating all curves costs about what one redraw costs (under 1 ms at 1920 px, M4), so a second set of buffers would only add memory and a second resize path. Pinning matters because the file dialogs are asynchronous.


## D56: run-time libraries are package dependencies
- **Decision:**
  - The `.deb` adds to `$auto` (which covers the linked libpipewire and fontconfig) the libraries the windowing stack opens with `dlopen`: `libx11-6`, `libx11-xcb1`, `libxcursor1`, `libxi6`, `libxkbcommon0`, `libxkbcommon-x11-0`, `libwayland-client0`, `libwayland-cursor0`, `libwayland-egl1`, `libegl1` and `libgl1`. They are `Depends`.
  - The `.rpm` requires the same libraries by soname (`libX11.so.6()(64bit)` and so on), the form rpm's own automatic dependencies take, so any distribution's package that provides them satisfies it.
  - `xdg-desktop-portal` is recommended (the file dialogs use it), and `gnome-shell-extension-appindicator` is suggested.
- **How they were found:** `LD_DEBUG=files` names the object that asked for each library. Under Xvfb the binary itself opened libX11, libX11-xcb, libXcursor, libXi, libxkbcommon-x11 (which brings libxkbcommon) and libGL. Under a headless Weston it opened libwayland-client, libwayland-egl and libEGL; winit opens libwayland-cursor and libxkbcommon once a pointer and keyboard exist, which a headless compositor has neither of. Everything else that loaded came from these or from libpipewire's own plugins.
- **Alternatives:** `Recommends` for the display libraries, because a session uses either X11 or Wayland; recommending the AppIndicator extension; leaving them out, as before, because every desktop already has them.
- **Reason:** without one of these libraries the window cannot open, and the package manager can only guarantee what is declared. The X11 and Wayland libraries are small, every desktop installs them, and XWayland sessions use both. The AppIndicator extension depends on gnome-shell, so recommending it would pull GNOME onto KDE and other desktops whose panels already host the tray; on GNOME it is what makes the tray visible, which a suggestion and the README explain. The portal is the normal file dialog path, but OxiTone works without it, so a recommendation fits.
- **Verified:** on a clean `debian:sid`, `apt install ./oxitone_*.deb` pulled everything, `check-installed.sh` found each soname with `ldconfig -p`, and the installed app ran and processed audio (M7 in the plan). In CI, `dnf install ./oxitone-*.rpm` on a clean `fedora:latest` did the same for the sonames.

## D57: AppStream metainfo, hicolor icons and screenshots
- **Decision:** `data/io.github.oxitone.OxiTone.metainfo.xml` describes the app for software centres, with three screenshots from `docs/screenshots/` linked through `raw.githubusercontent.com` on `main`. PNG icons at 16–512 px are committed under `data/icons/hicolor/`, rendered from the SVG by `packaging/render-icons.sh`, and installed next to the scalable icon. The metainfo's `<releases>` entry is written during the build by `set-version.sh`, as `Cargo.toml`'s version is, with `type="development"` for pre-releases.
- **Alternatives:** rendering the icons during each package build; keeping a release history in the metainfo by hand.
- **Reason:** committed icons make the three builds identical and need no SVG renderer in three containers; the script makes them reproducible. The version lives in the tags (D21), so the release entry has to be stamped at build time like everything else that carries the version. Screenshot URLs on `main` change only with releases. `appstreamcli validate` accepts the file (pedantic notes only for the uppercase id and the empty releases on the branches), and CI validates it with the desktop entry.
- **App id:** the metainfo uses `io.github.oxitone.OxiTone`, as the M7 brief named the file. D19 is still open, and changing the id is now costlier: software centres and AppImage tools key on it.

## D58: the RPM is built with cargo-generate-rpm in fedora:latest
- **Decision:** `packaging/build-rpm.sh` builds the release binary and packages it with cargo-generate-rpm, from `[package.metadata.generate-rpm]` in `crates/oxitone-app/Cargo.toml`: the same files as the `.deb` plus the licence under `/usr/share/licenses`. Pre-release versions become `X.Y.Z~pre`, which rpm sorts before `X.Y.Z`. It runs in a `fedora:latest` container and produces an unsigned package; the Release workflow signs it.
- **Alternatives:** a spec file built with rpmbuild.
- **Reason:** cargo-generate-rpm reads its files from the crate's metadata next to cargo-deb's, needs no spec file, `%install` section or rpmbuild tree, and takes its automatic library requirements the way rpm does. A spec file would duplicate the build (`cargo build` inside `%build`) and the file list. Signing is separate so the build job holds no secret.

## D59: a dnf repository next to the apt repository, signed with the same key
- **Decision:**
  - The Pages site keeps the apt repository at its root, so existing sources keep working, and adds a dnf repository under `/rpm`: the packages (signed with `rpmsign --addsign`), `createrepo_c` metadata with an armored detached signature `repodata/repomd.xml.asc`, the public key `RPM-GPG-KEY-oxitone`, and `oxitone.repo` with `gpgcheck=1` and `repo_gpgcheck=1`. `packaging/build-site.sh` builds both from one directory of packages.
  - Like the apt repository it is rebuilt on every final release from the assets of every final release; re-signing a package replaces its signature, so the result does not depend on how often it ran. Pre-releases are left out.
  - Both repositories are signed with one Ed25519 key (the user's decision). The secret keeps its name, `APT_SIGNING_KEY`.
- **Alternatives:** a second key for rpm; renaming the secret to something neutral; signing only the metadata, or only the packages.
- **Reason:** one key means one secret to create, store offline and rotate, and both repositories are equally trusted anyway since they come from the same workflow. Keeping the secret's name spares a user who already created it a second step, at the cost of a name that now undersells it; the docs say it signs both. `gpgcheck` protects a package downloaded on its own and `repo_gpgcheck` protects the metadata (which a replayed old `repomd.xml` could otherwise downgrade), so both are on.
- **Verified:** `rpm --checksig` accepted the Ed25519 signature against the exported key. Ubuntu's dnf 4 built its cache from a site served over HTTP with the right key and refused it ("repomd.xml GPG signature verification error") with a wrong one. In CI on `fedora:latest`, dnf5 refused the repository with a wrong key ("Signing key not found") and installed from it with the right one, importing the key once for the metadata and once for the package. On `debian:sid`, apt refused the wrong key and installed with the right one, over HTTP in this session and from `file://` in CI.

## D60: the AppImage: appimagetool, AlmaLinux 9, nothing bundled
- **Decision:**
  - `packaging/build-appimage.sh` assembles an AppDir by hand (binary, desktop entry, metainfo, icons, `AppRun` as a symlink to the binary) and packs it with appimagetool, with update information `gh-releases-zsync|mateusrdp|oxitone|latest|OxiTone-*-x86_64.AppImage.zsync` and the `.zsync` file it generates.
  - It is built in `almalinux:9`, so it needs **glibc 2.34** or newer, and it needs a system **PipeWire 1.0** or newer. That covers RHEL/AlmaLinux/Rocky 9.4+, Ubuntu 24.04+, Debian 13+ and Fedora 40+; Ubuntu 22.04 and Debian 12 have glibc that would do but ship PipeWire 0.3.
  - **Nothing is bundled but the binary.** libpipewire and libspa must match the system's daemon and SPA plugins; GL/EGL, libdrm and the X11, XCB and Wayland client libraries must match the system's drivers and display server; fontconfig, FreeType and libc are on the AppImage exclude list. What is left, xkbcommon and the X cursor and input extensions, is on every desktop and opened by soname like the rest, so bundling it would add size and a second copy for no gain.
  - "Start at login" writes the AppImage's own path. The runtime runs the binary from a temporary mount (`APPDIR`) and names the file in `APPIMAGE`, so the autostart entry uses `APPIMAGE`, but only while the executable is inside `APPDIR`: AppImages export both variables to everything they start, and an installed OxiTone launched from an AppImage terminal must not write that terminal's path. The executable path is used nowhere else.
- **Alternatives:** linuxdeploy; an Ubuntu 22.04 or Debian 12 base; bundling xkbcommon and the X extensions; no update information.
- **Reason:** linuxdeploy's strength is collecting and patching bundled libraries, and with nothing to bundle a plain AppDir and appimagetool are simpler. AlmaLinux 9 is the oldest base whose own packages provide PipeWire 1.0 headers (`pipewire-devel` in CRB), which the code is written against (D2); an older glibc would not widen the audience, because PipeWire 1.0 is required at run time anyway. Update information costs one argument and lets AppImageUpdate and AppImageLauncher update in place with zsync deltas, and `latest` points only at final releases, so pre-releases are never offered as updates.
- **Verified:** CI builds the AppImage in `almalinux:9` and runs it on `debian:sid`, `fedora:latest` and `almalinux:9`; the build checks the glibc the binary needs. An AppImage built in this session (on Ubuntu 24.04, so needing glibc 2.39) started from a clean `debian:sid` with only PipeWire, fontconfig and the display libraries installed, processed audio (+12.00 dB on output and input), registered its tray icon, and its "Start at login" entry read `Exec=/opt/OxiTone-0.1.0-x86_64.AppImage --hidden`. Its runtime warned that the metainfo should be named `.appdata.xml`; the `.metainfo.xml` name is the current AppStream one and is kept.

## D61: CI builds and install-tests the packages on PRs that touch packaging
- **Decision:** a `Packages` workflow builds the `.deb`, `.rpm` and AppImage in their release containers, installs each package file on a clean system, builds both repositories with a throwaway key, installs from them (and checks that a wrong key is refused) on `debian:sid` and `fedora:latest`, and runs the AppImage on Debian sid, Fedora and AlmaLinux 9. It runs on pull requests that change `packaging/`, `data/`, the manifests, the app's build script or the two workflows, and by hand. The Release workflow calls the same workflow, so a release is published only after the same tests pass. It is not a required check, and the `check` job is unchanged.
- **Alternatives:** building packages on every PR as part of `check`; building them only in the Release workflow.
- **Reason:** packaging breaks through packaging files, dependencies and the container images, and finding that during a release from `main` (which nobody may push to) is the most expensive time. Three release builds take far longer than `check`, so running them on every PR would slow every change for a few. Calling one workflow from both places means what the PR tested is what the release builds.

## D62: the Release workflow publishes three formats and two repositories *(supersedes D21's steps 1 and 3)*
- **Decision:** after working out the version (unchanged), the Release workflow calls the Packages workflow (D61) with it, signs the `.rpm`, and creates the release with the `.deb`, the `.rpm`, the AppImage and its `.zsync`. For final releases it then downloads the `.deb` and `.rpm` assets of every final release and deploys one Pages site with both repositories (D59). Pre-releases get the release assets only.
- **Reason:** as in D21, the releases are the only state: the site can always be rebuilt from them, and `main` is never written by automation.

## D63: built-in curves for both EQs, loudness-neutral, parametric EQ off by default
- **Decision:** each built-in curve is defined once as a few parametric bands (low/high shelves and bells, fitted to the D26 anchor curves and rounded; within 0.5 dB of them). Every built-in profile carries it for both EQs: the parametric EQ gets the bands, the graphic EQ gets their response sampled at its 32 centres. Each EQ's preamp makes its curve loudness-neutral: the change in level of pink noise under ITU-R BS.1770 K-weighting, evaluated on the EQ's realised response, is cancelled (to 0.1 dB). Plugins declare `bypassed_by_default`; the parametric EQ does, so in any profile without its own setting (Flat, new profiles, the built-ins) only the graphic EQ runs.
- **Alternatives:**
  - Keeping the anchor curves for the graphic EQ and fitting the parametric bands to them: two definitions that can drift apart.
  - Preamp cancelling the largest boost (D26): clip-proof, but every curve sounded 3–5 dB quieter than the EQ switched off, which reads as "worse".
  - Preamp cancelling the mean gain in dB: treats a 30 Hz change like a 3 kHz one, so bass-heavy curves end up audibly louder or quieter.
  - Setting the bypass only in the built-in files: new and flat profiles would run both EQs.
- **Reason:** switching between off and a preset, or between the two EQs, should change only the tonal balance. One definition guarantees both EQs agree (up to the graphic EQ's ripple between centres, below 1 dB). K-weighting is the standard loudness weighting and costs nothing at run time: it is evaluated once when the built-ins are written. The trade-off is headroom: a curve with boosts can push full-scale material above 0 dBFS, as any EQ boost does with the preamp at 0.

## D64: the output pipeline cancels the device's volume; OxiTone Output carries it over
- **Decision:** while the output pipeline is on, the output chain ends in a gain stage that cancels the target device's volume, and when OxiTone takes over as the default sink it starts OxiTone Output at that same volume. The device's volume is read-only to OxiTone: the engine binds every sink that can be a device, follows its `Props` (master `volume` times the mean of `channelVolumes`) and keeps it in the graph; a sink that reports nothing by the next roundtrip counts as unity. The takeover waits until the volume is known. The gain stage is lock-free: the control side stores a linear gain in an atomic and the audio thread ramps to it over one block (a gain of exactly 1.0 costs nothing). The input pipeline is unchanged.
- **Alternatives:**
  - Leave both volumes to stack: OxiTone Output's `monitor.channel-volumes` applies its volume to the audio on top of the device's. With both at 70%, processing on was 9.3 dB quieter than off on Flat (measured: −33.96 vs −24.66 dBFS at the device's monitor, which sits before the device's volume).
  - Set OxiTone Output to 100% when taking over: equal at the moment of the switch, but the same slider position is 9.3 dB quieter with the pipeline on.
  - Hold the device at 100% and move its volume to OxiTone Output: the same slider mapping, but a crash while on leaves the device at full volume.
  - Drop `monitor.channel-volumes`: the volume keys, which act on the default sink, would do nothing while on.
- **Reason:** with the pipeline on or off, a volume setting then sounds the same on Flat, the volume keys keep working over the whole range, and the device's volume is never written, so a crash cannot make it loud. Measured against a null sink: off at 70% −32.35 dBFS; on with OxiTone Output carried over to 70% −32.35; the device changed to 50% while on −32.33; OxiTone Output at 50% −41.12 (−8.77 dB, as 0.5³ against 0.7³).
- **Limits:**
  - While the pipeline is on, changing the device's volume has no audible effect, because it is cancelled; the OxiTone Output volume is the master.
  - Raising OxiTone Output above the device's level gives the device more than full scale before its own attenuation. A device with a software volume attenuates in floating point, so this does not clip; a device with a hardware volume control can clip loud material.
  - A device balance is not cancelled per channel: the mean of the channel volumes is.
  - Turning the pipeline off hands the sound back to the device's own volume, not OxiTone Output's.
  - Measured against a null sink; on an ALSA sink only the volume readings were checked, not levels.
- **Reading the device volume:** a device node reports `Props` as two objects, the converter's (with `volume` and `channelVolumes`) and then its driver's (an ALSA sink's device, card and latency settings, with no volume; PipeWire `audioadapter.c`, `follower_enum_params`). Only objects that carry a volume are read. Treating the driver's object as unity made OxiTone see every ALSA device at 100%: it carried 100% over to OxiTone Output and cancelled nothing (seen on an HDMI sink at 70%). A null sink has no driver object, which is why the first null-sink measurements did not show it.
- **WirePlumber 0.5:** its `state-stream.lua` restores Props on every new `Audio/*` node without `device.routes` (OxiTone Output is one), writing the stored volume or, with none stored, the default playback volume of 1.0. That could land after the carried-over volume and set OxiTone Output to 100%. OxiTone Output is therefore created with `state.restore-props = false`, which skips that restore and also stops WirePlumber storing its volume. OxiTone Input keeps WirePlumber's restore, since its volume is the user's recording level.

## D65: knobs for gain and Q, with wheel, drag and pinch
- **Decision:** in the parametric band table, gain and Q each have a knob next to the typed field. One `Knob` component has both scales over 270°: gain is linear over ±24 dB with its arc starting at 0 dB, and Q is logarithmic over 0.1–40. Dragging 200 px vertically covers the whole range. Each scroll-wheel notch up adds 0.5 dB or multiplies Q by 1.1, the same steps as the curve's arrow keys and Page Up; scrolling down does the reverse. On Q, pinching in raises Q and pinching out lowers it. Q follows the pinch scale to the power −2, starting from its value when the gesture began. Pinching on the curve does the same for the band under the pointer, or else for the selected one. Gain has no pinch. Scroll deltas build up into quarter-notch steps (`SteppedTouchArea`, shared by the knobs and the curve), so a trackpad's small pixel deltas still change a value that the model rounds (gain to 0.1 dB, Q to 3 significant digits). The ranges come from the Rust constants through `ParametricEqUi.max-gain`, `min-q` and `max-q`. The gain knob is disabled for filter types without gain.
- **Alternatives:**
  - Replacing the fields with the knobs: no way to type an exact value.
  - Treating each scroll event as one whole step, as the curve does: trackpads send many small events, so the value would race. Applying each event's exact fraction stalls instead, because the rounding swallows steps that small.
  - Pinch exponent −1: a comfortable pinch then covers only a factor of two to three.
- **Reason:** a knob keeps the row compact and gives direct manipulation. A log scale gives each decade of Q the same travel. Pinching in narrows the band, which matches a tighter (higher) Q.
- **Limits:** Slint's `ScaleRotateGestureHandler` gets trackpad pinches only on macOS and iOS, because winit 0.30 reports `PinchGesture` only there. On Linux, pinching works on touchscreens. Trackpad pinches will start working once winit and Slint support the Wayland/X11 gesture protocols. Pinch was not tested here, because Xvfb has no touch input. Drag, wheel up and wheel down were tested on both knobs, and so was the disabled state.

## D66: undo and redo as whole-profile snapshots, per pipeline
- **Decision:** each pipeline keeps up to 200 undo steps, each a snapshot of its whole profile. Every profile change pushes one: plugin edits, bypass switches and grouping changes. Continuous adjustments name their control (`Editor::adjust` with a `Control`, e.g. band 2's Q). Repeated adjustments of the same control in the same plugin, pipeline and group extend the newest step. A checkpoint from the view starts a new step: a drag or pinch begins, or a typed value is applied. Activating another profile clears that pipeline's history; renaming does not. Undo and Redo sit in the toolbar, with Ctrl+Z, Ctrl+Shift+Z and Ctrl+Y on the window's root focus scope.
- **Alternatives:**
  - Inverse operations per edit: every plugin and every kind of change would need its own inverse, and grouping changes rewrite many sections at once.
  - Ending a step after a pause: needs a timer.
  - One step per edit event: a drag or a trackpad scroll would take dozens of undos.
  - One history across both pipelines: undo would change a pipeline that the window does not show.
- **Reason:** a profile is a few kilobytes, and its snapshot restores anything that changed, including channel grouping, through the same path as an edit (engine, saver, curves, views). Grouping by control needs no timer. Wheel and key input have no end event, so a series of them on one control is one step until another control is used or a new gesture begins. Ctrl+Z in a text field still undoes typing there, because the field handles the key first.

## D67: the parametric EQ view is one focus scope
- **Decision:** the nudge keys (arrows, Page Up/Down, Delete) moved from the curve to a `FocusScope` around the whole parametric view. They act on the selected band. Clicking the curve or a row, or using a knob, selects that band and focuses the scope; a knob also makes its row the selected band. Text fields and combo boxes keep the keys they handle, and everything they reject reaches the scope.
- **Alternatives:** keeping the keys on the curve. After clicking a row, a knob or a field, the keys did nothing until the curve was clicked again.
- **Reason:** the selected band is the one place that every control in the view agrees on, so keyboard input should follow the selection rather than the last element clicked.
- **Verified** under a headless sway (Wayland) session with a virtual pointer and keyboard. Wheel on the curve and on both knobs, a touchpad scroll (finger source with axis stop), dragging a knob and a handle, the nudge keys after using a knob, and every undo/redo path all worked. Pinch could not be produced there.

## D68: a setting to start minimised to tray
- **Decision:** the settings popup has "Start minimised to tray", saved as `start_hidden` in `state.json`. When it is on, every launch starts as with `--hidden`: only the tray icon shows, and with no tray the window shows anyway (D45). A launch while OxiTone is already running still shows the running window, because that launch is an explicit request to see it. "Start at login" keeps passing `--hidden`, so login starts hidden whatever this setting says.
- **Alternatives:**
  - Writing `--hidden` into the desktop entry's `Exec` when the setting changes: the system entry belongs to the package and is not writable, and a copy in `~/.local/share/applications` would shadow later package updates.
  - Remembering whether the window was shown at quit: a quit from the tray (window hidden) would silently make the next launch hidden.
- **Reason:** a stored preference read at start-up covers every way of launching (launcher, terminal, AppImage) with one code path that already exists for `--hidden`.

- **Verified** under Xvfb with a session bus and a minimal StatusNotifierWatcher: with the setting on, the tray item registered and no window was mapped; with it off, the window showed; with it on and no watcher, the window showed and the log said why. Turning the switch on in the popup wrote `"start_hidden": true`.

## D69: a hidden start waits for a tray that the last run had
- **Decision:** `state.json` keeps `tray_seen`: whether a tray host appeared during the last run. A hidden start (`--hidden`, "Start at login" or "Start minimised to tray") with no tray on the bus shows the window only if `tray_seen` is false. Otherwise it stays hidden, and the icon registers when the tray host appears (D45). `tray_seen` is set as soon as a tray appears, and cleared at exit only if none appeared during the whole run.
- **Problem:** at login, the panel registers `org.kde.StatusNotifierWatcher` after autostart apps start. The fallback in D45 then always showed the window, so neither "Start at login" nor "Start minimised to tray" (D68) started hidden after a reboot.
- **Alternatives:**
  - Waiting a few seconds for a tray before showing the window: a timer, and no fixed time fits every login.
  - Never showing the window on a hidden start: on a desktop with no tray, OxiTone would run with no visible sign.
  - Showing the window and hiding it when the tray appears: the window flashes at every login.
  - Keeping the last known tray state instead of "seen during the run": the panel often exits before OxiTone at logout, which would record no tray.
- **Reason:** whether a desktop has a tray rarely changes between logins, so the last run predicts it without waiting. If the tray is removed, one hidden start shows nothing (launching OxiTone again shows the window), and the next one shows the window.
- **Verified** under Xvfb with the watcher started 2 s after OxiTone: the first hidden start with no record showed the window and recorded the tray. The next starts with the setting and with `--hidden` stayed hidden and registered the icon. With no watcher at all, the start stayed hidden and cleared the record at exit. With the setting off, the window showed.

## D70: "Follow active device", the new default device selection *(card profile changes: D72)*
- **Decision:** the device selector offers "Follow active device", "Follow system default" and the devices. Following the active device, the target is the device WirePlumber would make the default if OxiTone's node were not there, by WirePlumber's own rules: the effective default while it names a real device; otherwise the most recent configured default that is present and whose card route is not unplugged (`Route` parameter `available` is not `no`), then the current target, then the highest-`priority.session` available device. Each pipeline keeps that history in memory (16 entries), from the configured default seen at startup and every real device the configured default changes to. The hand-back at quit or when turned off writes the most recent choice, even if it is unplugged. It is the default: `state.json` stores `follow` (`active` or `default`) next to `device`, and a missing `follow` means `active`. A device chosen in the app falls back to following the active device while it is missing (D36 followed the system default).
- **Problem (issue #24):** OxiTone holds the configured default, so WirePlumber's effective default is always OxiTone's node and its own device choice never shows. "Follow system default" therefore stayed on whatever device was the default at startup and ignored headphones being plugged in or reconnected.
- **Alternatives:**
  - Not taking the default and moving streams with `target.object`: per-stream bookkeeping, rejected in D14.
  - Reading WirePlumber's state file for its history: private to WirePlumber, and its format differs between 0.4 and 0.5.
  - Persisting OxiTone's history in `state.json`: the configured default already carries the most recent choice across restarts, because the hand-back writes it. Older choices are lost at restart, which matters only when the most recent one is unavailable.
  - Mapping an old `"device": null` to "Follow system default": that value was written by every install that never chose a device, so it did not express a choice, and the new behaviour is what such users expect.
- **Reason:** following the active device matches what the desktop does without OxiTone, so plugging in or reconnecting a device the user picked before, or unplugging a jack, moves the audio as expected. Handing back the most recent choice rather than the target keeps a fallback from being ranked above the user's choice in WirePlumber's own history. A separate `follow` key keeps `device` readable by older versions.

## D71: Pages are deployed by a workflow of their own, in a separate job
- **Decision:** the repository site moved from the Release workflow's `repositories` job to a Pages workflow (`workflow_call` and `workflow_dispatch`, `main` only). Its `build` job downloads every final release, builds and signs the site and uploads it as `github-pages-<run attempt>`; a separate `deploy` job runs `deploy-pages` with that name. Release calls it for final releases, with the secrets inherited.
- **Problem:** the 1.0.9 release was published, but Pages kept serving 1.0.8. In the first attempt, `deploy-pages` listed the run's artifacts 0.3 s after the upload finished, in the same job, and found none. Re-running the job then failed because `deploy-pages` finds the artifact by name, refuses more than one, and the first attempt's `github-pages` artifact is kept.
- **Alternatives:**
  - Keeping one job and retrying the deployment: a loop around an eventually consistent listing.
  - Calling the Pages deployment API with the artifact id from `upload-pages-artifact`: reimplements `deploy-pages`, including its status polling.
  - Deleting the earlier artifact before uploading: needs `actions: write` and still leaves the listing race.
- **Reason:** a deployment job of its own is the setup `deploy-pages` documents, and the job boundary orders the listing after the upload is visible. One artifact name per attempt makes re-runs work. As the site is rebuilt from the releases alone (D62), running the workflow by hand redeploys it at any time without a release.

## D72: following the active device follows card profile changes *(chosen devices and the layout loop: D73)*
- **Decision:** each remembered device (the history of D70 and the current target) also keeps the name of its card (`device.name` of its `device.id`). When its node is gone but the card is present, it leads to the card's highest-priority available device (or any device of it), and the history entry is renamed to that device. While the card's active profile lists the pipeline's class (`Audio/Sink` or `Audio/Source` in the `Profile` parameter's `classes`) but no such node exists yet, following the active device yields no target: the pipeline unlinks and waits for the node. A profile without that class ("off", input only), or the card going away, lets the search continue to the next choice and then to the highest priority. The engine subscribes to `Profile` alongside `Route` on every `Audio/Device`.
- **Problem:** switching a card from 7.1 to stereo replaces `…analog-surround-71` with `…analog-stereo`. The old name matched nothing, so OxiTone fell back to another device (by priority or an older choice), and then kept it as the current target once the stereo node appeared. Desktop settings show OxiTone Output as the default, so the profile change was not a default change OxiTone could follow; the workaround was to select the real device, change the profile and select OxiTone Output again, which interrupts playback.
- **Alternatives:**
  - Dropping the "keep the current target" step so that priority decides as in WirePlumber: works only when the card's new node outranks every other device, and still detours through another device while the new node is created.
  - Matching node names by prefix: ALSA's naming is not a contract, and Bluetooth names differ.
  - Waiting whenever the card exists: a profile with no device of that kind would leave the pipeline silent for good.
- **Reason:** to the user the card is the device, and its profile is a setting of it. The card name is stable across profile changes and restarts, and the profile's classes say whether a node is coming, so the pipeline moves straight from the old node to the new one, with no detour and no timer. Renaming the history entry keeps the hand-back (D70) pointing at a device that exists.
- **Not verified live:** the container has no sound hardware, so a real profile switch could not be run; the parsing follows `alsa-acp-device.c` and the selection is unit-tested. The earlier live checks (hotplug, return to an earlier choice, hand-back) still pass.

## D73: no choice from a stand-in default; chosen devices follow their card; the volume survives a new layout
- **Decision:**
  - The effective default counts as the session manager's choice only while the configured default is not OxiTone's own node (`DefaultDevice::session_choice`), for following the active device and the system default alike.
  - A device chosen in the app stores its card and description next to its node name (`device_card`, `device_description`). While its node is missing, it resolves through its card as in D72 (waiting while the card's profile is bringing a device of that kind), and the engine reports the new node (`Event::Chosen`, with the previous name so a newer choice is not overwritten). The app stores it. A missing chosen device is shown by its description.
  - When OxiTone Output is re-created for a new layout, the replacement is created at the old node's volume. The engine follows OxiTone Output's `Props` as it does a device's.
- **Problem:** after switching an HDMI card's profile (7.1 to stereo, on the user's machine), OxiTone alternated between the HDMI node and a USB interface about 810 times in 17 seconds, re-creating OxiTone Output each time, until processing was turned off. Re-creating OxiTone Output for the new layout removes it for a moment while the configured default still names it; WirePlumber then shows a stand-in (here the USB interface) as the effective default. OxiTone took that as a choice and moved to it; its different layout (`AUX0,AUX1`) re-created OxiTone Output again, which revealed the HDMI node as the stand-in, and so on. WirePlumber logged `wp_properties_get: assertion 'self != NULL' failed` at the start, from a node removed while it was handling it. Each takeover also set OxiTone Output's volume, so desktop settings showed the default device and the volume changing in a loop. Separately, a device chosen in the app whose profile changed showed its raw node name with "(not connected)".
- **Alternatives:**
  - Ignoring effective-default changes while a re-creation is in progress: needs a notion of "in progress" spanning several registry batches; the configured default already says whose choice the effective default is.
  - Keeping the old OxiTone Output until the new one exists: two nodes with the same name, and streams move between them unpredictably.
  - Carrying the device's volume over on a re-creation as at a takeover (D64): overwrites the user's OxiTone Output volume.
- **Reason:** the configured default is the user's choice; the effective default only resolves it. While the configured default is OxiTone's own node, nothing the effective default says is a choice. Storing the chosen device's card makes a device chosen in the app as robust to profile changes as a followed one, and a restart still finds it.
- **Verified:** unit tests (stand-in default for both follow modes, chosen device through a profile change and while unplugged, state round trip). Live with null sinks: a chosen device's description is stored on startup and shown while it is missing; quitting hands the default back. The loop itself depends on timing that the container's PipeWire did not reproduce; the mechanism is taken from the user's log.

## D74: the manual lives in `docs/`, and Settings links to the copy at the installed version's tag
- **Decision:** the user manual is Markdown in the repository: `docs/manual.md` lists every feature and links one page per feature in `docs/manual/`. Settings shows the version (`CARGO_PKG_VERSION`) next to Quit OxiTone, with a **Manual** link to `<repository>/blob/v<version>/docs/manual.md`, opened with Slint's `Platform.open-url`. If no browser starts, the message bar shows the address.
- **Problem:** the app had no in-app pointer to documentation or to its own version, and the README's feature list says what exists but not how to use it.
- **Alternatives:**
  - Linking to `main`: always reachable, but documents the latest release, not the installed one.
  - Shipping the manual in the packages and opening the local file: needs a renderer for Markdown or a generated HTML copy in every package format, and the AppImage's files live in a temporary mount.
  - Publishing HTML on the Pages site: the site holds the package repositories and is rebuilt from releases only (D62); a docs build would add a toolchain to the release.
  - The `webbrowser` or `open` crate: Slint's winit backend already opens URLs through `webbrowser`, and `Platform.open-url` exposes it.
- **Reason:** every release, pre-releases included, is tagged `vX.Y.Z`, and packaged builds carry that version (`set-version.sh`), so the link always shows the manual that matches the installed app; GitHub renders the Markdown and its relative links. Branch builds keep the placeholder version, which links the first release's manual.


## D75: the plugin order lives in the profile
- **Decision:** a profile may hold a top-level `"order"`, a list of plugin ids. `Profile::chain_order` resolves it against the registry: listed plugins in the listed order (duplicates ignored); a plugin the list does not name goes right after the nearest plugin that precedes it in the registry, or first if none does. Unknown ids are kept and written back after the known ones. Moving the plugins back into registry order (with no unknown ids) removes the field. The registry order is now only the default.
- **Alternatives:**
  - One order per pipeline in `state.json`: switching profiles would keep the order, but a profile could not say "noise reduction first" (the planned Microphone built-in), undo would not cover it, and a copied profile file would sound different on another machine.
  - Appending unlisted plugins at the end: a plugin added in a later version would always land last, wherever the registry places it.
  - Bumping the profile schema: the field is optional, and older builds keep unknown top-level fields verbatim, so a profile saved by this build still loads and round-trips there.
- **Reason:** the order is part of how a profile sounds once non-linear plugins exist. Keeping it in the profile makes undo/redo (D66), duplication and built-ins cover it with no extra code, and storing no field for the default order keeps unchanged profiles byte-for-byte as before.

## D76: a new plugin order warms up for 100 ms, then crossfades in over 10 ms
- **Decision:** when the order changes, `ChainController::set_profile` returns a new chain in that order (`Chain::with_fade_in`), and the pipeline sends it like a rate rebuild. On the audio thread the new chain adopts the running one (`Chain::adopt`); both process the same input, from a copy in scratch buffers that came with the new chain. For `REORDER_WARMUP_SECONDS` (0.1 s) the old chain's output is heard while the new one builds up its filter state, then a linear crossfade of `REORDER_FADE_SECONDS` (10 ms) follows, and the old chain goes back through the return ring (`Chain::take_finished`). A chain that declines (no fade requested, or a different rate or channel count) hands the old one straight back, so rate and layout rebuilds still switch at once. The slice table moved from `oxitone-pw` to `oxitone-core` for the scratch buffers.
- **Problem:** the order changes the signal path, so per-processor state cannot be kept: a filter that was fed the raw input would suddenly be fed another filter's output. A new chain starts with empty filter state, and a hard switch to it clicks.
- **Alternatives:**
  - A crossfade without warm-up: measured on a +24 dB bass boost at 100 Hz, the level dipped to 0.70 (−3 dB) with a 10 ms fade, 0.80 with 20 ms, 0.91 with 50 ms and 0.94 with 80 ms, because low, narrow filters take tens of milliseconds to build up from empty state. The step test alone passes all of these, so it does not catch the dip.
  - Permuting the existing processors on the audio thread: keeps each processor's state, but that state belongs to its old input, so the switch still produces a transient, and there is nothing to crossfade from.
  - Skipping the rebuild when every plugin is linear (both EQs commute): correct today, but a special case that the planned dynamics plugins make obsolete.
- **Reason:** with 50 ms of warm-up the dip was 0.977, with 100 ms 0.998 and with 200 ms 1.000; 100 ms is inaudible as a delay after a drop and leaves no measurable dip. The cost is running two chains for 110 ms per reorder, and scratch buffers of channels × 8192 samples (64 KiB at stereo) that are freed with the old chain.
- **Verified:** `tests/chain.rs::reordering_while_running_is_click_free` (switch at the output's peak, step within the sine's slope, level within 1 %; the same switch without a crossfade exceeds the step bound, and without warm-up the level check fails at 0.70), `tests/no_alloc.rs` (adoption, both chains and retirement allocate nothing). Live with a null sink: three reorders during a 1 kHz tone at −23 dBFS through a +12 dB profile, every 10 ms window at −11.00 dBFS and the largest step within the sine's slope.

## D77: the plugin list is reordered by dragging rows
- **Decision:** `PluginList` in `main.slint` places its rows by hand (`y` per row) instead of in a layout. A press that moves more than 4 px becomes a drag: the row follows the pointer, raised with a shadow, and the rows it passes slide aside (120 ms); on release it drops into the row it is over and `Host.move-plugin(from, to)` fires. A press without movement still selects; the bypass switch keeps its own events. Rows map to plugins only in `App::rows` (`src/ui/mod.rs`); selection, views, curves, edits and undo keys keep using registry indices, so nothing else changed. A move is one undo step.
- **Alternatives:**
  - Slint's `DragArea` and `DropArea`: built for moving data between elements and applications, with no live preview of the new order.
  - Up and down buttons on each row: no extra state, but two more controls per row in a narrow list, and slower for longer chains.
  - Passing registry indices to Slint: the list order would leak into the plugin views, which pick their view through the selected row.
- **Reason:** dragging is what users expect for an ordered list, and placing rows by hand gives the sliding preview with a few properties and no extra components. Mapping rows in one place keeps the reorder from touching the plugin model and the views.
- **Not done:** keyboard reordering. Rows take no focus yet; it fits with focusable rows if they come.

## D78: "Hide disabled" filters the plugin list
- **Decision:** a "Hide disabled" checkbox next to the **Plugins** heading leaves bypassed plugins out of the list, apart from the selected one; it disappears once another plugin is selected. One setting for both tabs, saved as `hide_bypassed` in `state.json` (default off). Dragging works on the filtered list: the moved plugin takes the place of the plugin it is dropped on, in the full order.
- **Alternatives:**
  - Hiding the selected plugin too: bypassing it would pull its row and controls away under the pointer.
  - One setting per pipeline: a view preference, not part of how a pipeline sounds.
- **Reason:** with more plugins coming, most users will run a few of them; the list should show what is active without losing the one being edited.

## D79: the registry is a catalogue plus one default order per pipeline
- **Decision:** `Registry` holds every plugin once (`register`), and each pipeline lists the plugins it runs in its default order (`place(kind, id)`; `default_order`, `runs_in`). Catalogue indices are global and stable, so views, curves, undo keys and meters keep addressing plugins by registry index. `Profile::chain_order(registry, kind)` resolves a profile's `order` against the pipeline's own set. Sections and `order` entries for plugins the pipeline does not run are ignored for processing, kept in the stored list after the known ones, and written back unchanged. The UI list shows the tab's plugins only, and the combined curve treats the others as bypassed.
- **Alternatives:**
  - One registry per pipeline: indices would differ between tabs, and every index-keyed structure (views, curves, history keys, meters) would need the pipeline as well.
  - Dropping the unknown entries on save: a profile edited on the other pipeline's build, or by a later version, would lose them.
- **Reason:** a noise gate on the input and a limiter on the output are different sets, but the same profile file format and the same plugin ids must work for both.
- **Verified:** `tests/profiles.rs::each_pipeline_orders_its_own_plugins_and_profiles_keep_the_rest`, and the registry unit tests.

## D80: latency is a frame count summed by the chain and published from the PipeWire thread
- **Decision:** `Processor::latency()` returns frames (default 0). `Chain::latency()` sums its processors; while a reordered chain fades in it reports the new chain's own value. `PluginControl::latency()` reports the value after the last `apply`, so `ChainController::latency()` knows the sum before the audio thread takes a change. After every profile change, chain build and rate rebuild, `Pipeline::sync_latency` compares that sum with the one last published and, if it differs, calls `DspFilter::set_latency`, which sets the ProcessLatency param (`rate` = frames) with `pw_filter_update_params`. This runs on the PipeWire thread only. The audio thread never touches it.
- **Alternatives:**
  - Publishing from the process callback: `pw_filter_update_params` takes locks and allocates.
  - Seconds or nanoseconds in the trait: plugins would convert at every rate change; the filter's `rate` field is already a frame count at the stream rate.
  - Reporting the old chain's latency until the fade ends: the graph would be compensated for the wrong delay for the whole 110 ms warm-up, and again after it.
- **Test-only plugin:** a pass-through delay (`latency_probe`) exists only behind the cargo feature `test-plugins` (and `cfg(test)`); the core crate has a self dev-dependency enabling it, and the app forwards the feature. A release build contains no trace of it.
- **Verified:** `tests/latency.rs` (an impulse arrives exactly the reported frames later for 0, 1, 100, 300 and 1000 frames; the control side knows the value before the audio thread does; a reordered chain reports its own value while fading in). Live, null sink: `pw-dump` shows ProcessLatency `rate` 0, 480 and 1024 for those settings, and 256 → 259 when the delay is edited in the running UI. `jack_iodelay` (via pw-jack) measured 1024 frames of loopback at N = 0, 1504 at N = 480 and 2048 at N = 1024.

## D81: meters are relaxed atomics read on frame ticks, with no timer
- **Decision:** each plugin has `VALUES_PER_PLUGIN` (4) `AtomicU32` slots per pipeline (`Meters`, one array per pipeline, created in `main` and handed to the controller and the UI). A processor receives a `MeterWriter` in `instantiate` and publishes with `set(slot, f32)`, one relaxed store per value per quantum, no other call. The UI reads with `Live.read(slot, animation-tick())`, a pure Slint callback bound in the meter widgets as `Live.streaming ? Live.read(slot, animation-tick()) : rest`. The callback returns `Meters::read(selected plugin, slot)` for the shown pipeline. The engine sends `Event::Streaming { kind, streaming }` from the filter's state changes, and the host sets `Live.streaming` for the shown tab.
- **Why it rests:** a binding that depends on `animation-tick()` is re-evaluated once per rendered frame and keeps asking for the next frame, but only while an item using it is on screen. A hidden window, another page, or a different tab renders no such item. When audio stops, `streaming` turns false, the binding no longer calls `animation-tick()`, and it stops asking for frames.
- **Alternatives:**
  - A `Timer` pushing values into properties: wakes the process at a fixed rate whether or not anything is shown (against the no-timers rule), and runs out of step with frames.
  - The audio thread waking the UI per quantum (an event): the audio thread would make a system call, and the UI would redraw at the quantum rate, not the display's.
  - Atomics with `Release`/`Acquire` or a seqlock: the values are independent floats, a torn pair across slots is not visible in a meter, and relaxed stores cost the least.
- **Verified live** (release build, Xvfb, llvmpipe, a stereo 1 kHz tone, probe page): 310 frames in 5 s while visible and streaming (62 fps); 0 frames in 5 s with no audio, with audio on the Graphic EQ page, with the window minimised, and after the audio stopped.

## D82: the dynamics core works in blocks of 128 frames, with SIMD across frames
- **Decision:** `oxitone_dsp::dynamics::Dynamics` processes a channel group in blocks of 128 frames. A block runs four vectorised passes over contiguous planar buffers: detector power (the maximum of |x|² over the detecting channels, so linked detection costs one pass for any group size, LFE masked out), the gain computer, the ballistics, and the gain applied to every channel. Only the ballistics recurrence is sequential. RMS is a one-pole mean square on the linked power. The sidechain high-pass is an f32 Butterworth that affects only the detector. The curve (Giannoulis soft knee, compressor or expander) is evaluated in dB with fast `log2`/`exp2`; smoothing runs on the gain reduction in dB; makeup is added after it with a 5 ms smoothing, so changing it does not disturb the envelope. Lookahead is a `SlidingMax` of window L + 1 over the power (monotonic deque in a fixed buffer) plus a `LookaheadDelay` of L frames, preallocated for 192 kHz at the largest setting. Parameter changes replace coefficients and keep the envelope: no crossfade.
- **Alternatives:**
  - SIMD across channels, as in the EQ banks: dynamics have one gain per group, so the per-sample work is the gain computer and the recurrence, not per-channel state; across channels it would leave most lanes idle for stereo.
  - A per-sample loop with one `log` and `exp` per sample using `std`: 2.9 and 2.3 ns per value against 0.46 and 0.55 ns for the fast versions (below).
  - f64 detectors: not needed; the f32 high-pass and power stay within the accuracy tests.
- **Fast math:** `fastmath::log2` (degree-5 minimax on the mantissa, split at √2) and `exp2` (degree-4 polynomial with the exponent built in the float bits). Worst error against `std` over the audio range is under 0.001 dB, ten times better than the 0.01 dB requirement (`fastmath` unit tests, `dynamics_timing`).
- **Verified:** `tests/dynamics.rs` (static curve through the engine, RMS 3 dB under peak, attack and release constants within 5 %, gate, linking over 1–64 channels, LFE masked, a per-sample f64 reference, a lookahead limiter, the envelope kept across a parameter change, the makeup ramp, the sidechain filter), `tests/dynamics_no_alloc.rs` (counting allocator).

## D83: the bass enhancer has no detector in its signal path
- **Decision:** the shaper is a static polynomial of the band, so the plugin does not use `oxitone-dsp::dynamics` for its sound. The harmonics follow the input level by construction (the 2nd rises 2 dB per dB of input, the 3rd 3 dB). The meters publish `power_to_db` of the block peak squared (D81, D82), so the fast logarithm is the only part of the core it uses.
- **Alternatives:**
  - Normalising the band level with a detector before the shaper, so that harmonics stay constant with level: it adds a gain stage whose attack and release are audible on bass notes, and the plan asked for the dynamics core only where a detector is needed.
  - An envelope-driven drive to keep the harmonic content steady on quiet passages: the same cost, and it changes the character of the effect with the material.
- **Reason:** no detector means no ballistics to tune, no extra state to hand over, and no gain that pumps with the bass.
- **Verified:** `tests/bass_enhancer.rs::a_60_hz_sine_gets_the_designed_harmonics`, and live: 60 Hz at −30 dBFS with Amount 100 %, Drive +6 dB gave the 2nd harmonic at −58.3 dBFS against −57 dBFS from the closed form, which is the design with the low-pass gain included.

## D84: a corner-free soft limit before the polynomial, and drive up to +12 dB
- **Decision:** the driven band goes through `limit(v)`, the identity up to |v| = 0.5 and a quadratic ease to 1 with zero slope after it (continuous in value and slope), before the polynomial `even·u² + odd·u³`. Drive ranges from −12 to +12 dB (the first plan allowed +24).
- **Alternatives:**
  - A hard clamp at ±1: a flattened bass wave has corners, whose spectrum reaches the treble. Measured at 40 Hz and +12 dB it put about −26 dBFS above 12 kHz.
  - Oversampling the shaper: it removes aliasing, but the content above 12 kHz here is not aliasing; it is the steep edges of the flattened wave, which oversampling does not remove. It would also cost 4 to 8 times the processing.
  - `tanh`: smooth, but never exact, so even a small band is changed. The limit is exact up to the knee, so the closed-form harmonics hold there.
- **Finding:** the plan's criterion "everything above 12 kHz below −90 dBFS" cannot hold for a full-scale bass that is driven into the limit. Measured above 12 kHz: below −100 dBFS (about −150 dBFS in practice) while the driven band stays under the knee; −85 dBFS at 40 and 120 Hz and about −70 dBFS at 250 Hz, +12 dB, for full-scale overdriven bass. The criterion in the plan is revised to these numbers.
- **Verified:** `tests/bass_enhancer.rs` (`nothing_is_added_above_12_khz_while_the_band_is_inside_the_polynomial` at 44.1, 48 and 96 kHz; `overdriven_bass_adds_only_the_edges_of_a_flattened_wave`), and the `limit` unit tests (exact to the knee, no slope corner, bounded).

## D85: loudness compensation by simulating the plugin on the control side
- **Decision:** on every `apply`, for each distinct set of group settings, the control side runs the real `BassProcessor` over 1.65 s of deterministic pink noise at −18 dBFS RMS (0.15 s to settle, 1.5 s measured), compares the K-weighted mean square with the input's, and scales the dry and wet gains by 1/√ratio. At amount 0 the factor is exactly 1.0, so the plugin is bit-exact. The K-weighting is a time-domain filter in `oxitone-dsp::loudness` (the standard's Vh/Vb shelf and the RLB high-pass), and `PinkNoise` is a seeded generator with an exact RMS.
- **Alternatives:**
  - A closed form from the harmonic levels: pink noise has no single frequency, and the polynomial is not linear, so the closed form is only an approximation.
  - Compensating at run time from the meters: it needs a detector and changes with the music.
  - Measuring a sine: the loudness change of noise differs from a sine's.
- **Reason:** it uses the code that runs on the audio thread, so what it measures is what plays. The cost is on the control side: 3.3 ms per distinct setting in release (`tests/bass_timing.rs`), once per edit.
- **Accuracy:** the compensation is exact at the −18 dBFS reference by construction (0.2 LU after a different 8 s noise draw), because the level the plugin sees changes the amount of harmonics. At ±6 dB around the reference the loudness change is under 0.02 LU at the default settings and 0.35 to 0.41 LU for strong settings (Amount 1, Drive +12 dB). The plan's ±0.5 LU holds. A 0.5 s measurement varied by 0.14 LU between noise draws, so the measured window is 1.5 s.
- **Verified:** `tests/bass_enhancer.rs` (`switching_on_keeps_the_loudness_of_pink_noise`, `compensation_grows_with_the_amount`), `loudness` and `noise` unit tests. Live: the RMS of a 60 Hz sine at −30 dBFS changed by 0.03 dB with the plugin on.

## D86: the processor keeps its filters and shaper per channel, and sleeps when every shaper is off
- **Decision:** the control side sends an `Update` through the lock-free handover with the changed low-pass bank, high-pass bank and per-channel shapers. The processor holds the current and target shaper for each channel and crossfades gains over the block (a per-sample ramp, a steady fast path otherwise). When every channel's current and target shaper is off (dry 1, wet 0) it does no work, and when it wakes, `prepare` clears the filter state so no old samples leak out. Control only sends banks that changed, and leaves a channel's filters alone while its shaper is off. The plugin is placed in the output pipeline only, after the EQs, and is bypassed by default.
- **Alternatives:**
  - Always running the filters: the plugin would cost full price while it is off.
  - Keeping the filter state while asleep: it would hold stale samples that burst out on waking.
  - Placing it in both pipelines: bass enhancement is made for speakers, and a microphone input has no use for it.
- **Verified:** `tests/bass_enhancer.rs` (bit-exact bypass and amount 0, no clicks on switching on and off or when moving any control, channel groups kept apart), `tests/bass_no_alloc.rs` (zero allocations over every change, including waking), `tests/profiles.rs` (output only; input profiles keep the section).

## D87: the gate is a state machine in the dynamics core, not a `Curve` with `Ballistics`
- **Decision:** `dynamics::Gate` keeps an open/closed decision, a hold counter and a smoothed gain. It reuses the core's `linked_magnitude`, `HighPass`, `Ballistics` (`AttackOn::RisingGain`), fast math and gain apply, and none of `Curve`.
- **Alternatives:**
  - `Curve` in expand mode with a very high ratio and `Ballistics`: the earlier dynamics test did this. `Curve` has no memory, so there is no hysteresis and no hold; a signal near the threshold chatters at its own rate.
  - Adding hysteresis and hold inside `Dynamics`: every compressor and limiter would carry state they never use.
- **Reason:** hysteresis and hold are decisions that depend on the past. The state machine is a few lines, and everything with a cost (detector, filter, logarithm, gain apply) is shared.
- **Verified:** `tests/gate.rs`: `without_hold_or_hysteresis_the_same_clip_chatters` shows the negative control, `a_clip_of_words_over_room_noise_changes_state_once_per_word` the gate.

## D88: the detector is the instantaneous peak of the filtered linked signal, and hold is re-armed by every sample over the close level
- **Decision:** the level is the largest magnitude over the group's detecting channels after the sidechain high-pass. Thresholds are peak dBFS, so a sine of amplitude *A* reads 20·log10 *A*. A sample at or above the open level opens the gate; while open, a sample at or above the close level re-arms *Hold*, and the gate closes *Hold* after the last one. Hold has a floor of 5 ms. There is no envelope window and no lookahead, so latency is 0. Attack and release are time constants (63.2 %), as in D82.
- **Alternatives:**
  - An RMS or smoothed envelope: the threshold would depend on a window length, the close would lag, and the meter would no longer match the threshold marker.
  - Lookahead, so the first syllable is not attenuated: it adds latency to the input, which a call or monitoring path feels. Attack sets how much of a word is attenuated instead.
- **Reason:** with a peak detector the thresholds have the meaning the user sees on the meter, and hold alone bridges the dips inside a word.
- **Verified:** `hold_is_the_time_from_the_last_sample_over_the_close_level_to_the_fall` (50, 100, 500 ms, within 5 %), `attack_and_release_time_constants_are_within_five_percent` (44.1, 48, 96 kHz). Live: hold 100.0 ms, release 150.1 ms, attack 30.3 ms (nominal 100, 150, 30).

## D89: the gate smooths the distance to its target, not the gain
- **Finding:** a one-pole recursion on the absolute gain in f32 stalls short of the target. The step shrinks below the resolution of a number near −40: it stopped at −39.995 dB with a 50 ms release and about 0.2 dB short with 2 s.
- **Decision:** the gate smooths `distance = gain − target` towards 0 and snaps below 1e-4 dB. The gain is target + distance. A change of target moves the distance by the difference, so the gain stays continuous.
- **Alternatives:** f64 state (twice the memory traffic of the state, and the stall only moves); a larger snap on the gain (an audible step at long releases).
- **Later:** the shared `Ballistics` used by `Dynamics` had the same stall; D96 moves this smoothing into the core.
- **Verified:** the closed gain reads −39.99 dB live; `a_closed_gate_attenuates_by_its_range_and_zero_range_passes_everything`.

## D90: a gate update is a whole new set of gates, and the audio side inherits state from the old ones
- **Decision:** each `apply` builds a new `Vec<Gate>` (one per channel group) and sends it through the handover. The audio thread calls `Gate::inherit(&old)` and swaps, and returns the old gates to the control side with `retire_with`. `inherit` copies, from the old gate that contains the new gate's first member, the decision state (open, hold left, idle, gain) and the sidechain filter history per detecting channel. Bypass ramps to 0 dB with the attack and then sleeps: zero cost and bit-exact output. Waking resets the sidechain and starts open with the hold armed. The gate is first in the input default order and bypassed by default.
- **Alternatives:** separate Params and Regroup updates: with the single-slot mailbox a later update replaces an earlier one that has not been taken, so a regroup could be lost when a parameter edit follows it. One whole value cannot lose part of itself.
- **Reason:** regrouping or editing a control never restarts the gate from the open state, so there is no click and no burst of noise.
- **Verified:** `a_regrouped_gate_takes_the_gain_of_the_gate_it_replaces`, `a_replacement_gate_carries_on_exactly_where_the_old_one_was`, `new_settings_keep_the_state`, `tests/noise_gate.rs`, `tests/noise_gate_no_alloc.rs`.

## D91: the view draws the threshold over the level meter, and uses two meter slots
- **Decision:** `ThresholdMeter` is one Slint component: the live input level as a bar, the open threshold as a draggable marker, the hysteresis band shaded below it. A second strip shows the gain. Slot 0 is the block peak of the detector level, slot 1 the gain (D81). Hold, Release, Range, Hysteresis, Attack and the sidechain corner are under Advanced. The meters are dead while the gate is bypassed, since a sleeping gate measures nothing.
- **Alternatives:** a plain slider above a separate meter (the user matches two scales by eye); a timer in the view for the marker (D81 forbids timers).
- **Verified:** screenshot of the view; live render counter (see the plan, "Met by (M11)").

## D92: the limiter is a sliding maximum, a release and a moving average, in that order
- **Decision:** `dynamics::Limiter` turns each sample's level into the reduction that would bring it to the ceiling, then takes the largest reduction over a window of lookahead + 1 samples, releases it, and takes the mean over the same window. The gain multiplies the delayed audio. The mean is a running integer sum (2²⁰ steps per dB, rounded down), so it costs two additions per sample and cannot drift. The gain aims 0.002 dB under the ceiling, and a clamp at the exact ceiling only absorbs rounding. Without lookahead the attack is 0.1 ms and the clamp takes the rest. *Auto* release is the deeper of a 40 ms envelope and a slow one (200 ms attack, 800 ms release) that only charges when peaks keep coming. A block with nothing over the ceiling and no release under way skips the gain computer.
- **Alternatives:**
  - The minimum of required gain followed by a one-pole attack: the attack never quite arrives, so the clamp would do audible work.
  - A float running sum: it drifts, and needs periodic re-summing.
  - `Dynamics` with a very high ratio: it has no window, so it cannot ramp down ahead of a peak.
- **Reason:** every value in the mean already covers the sample it is applied to, so the ceiling holds by construction, and the ramp is as long as the lookahead.
- **Limits:** the device-volume cancel gain (D64) follows the chain. The ceiling holds at the device after its own volume, but the samples handed to a device below 100 % can exceed it, so a hardware volume control can still clip. Limiting after the cancel gain would cap loudness at the device's volume.
- **Verified:** `the_gain_alone_keeps_every_sample_under_the_ceiling` (without the clamp), `tests/limiter.rs` (ceiling at 44.1–192 kHz, bit-identical output under it, release within 5 %).

## D93: an LFE is limited by a gain of its own
- **Decision:** in each channel group the LFE gets a separate gain computer with the group's settings.
- **Alternatives:** one gain for the whole group (a bass effect ducks every speaker); leaving the LFE out of detection, as the plan suggested for linking (the ceiling would not hold on the LFE).
- **Reason:** the other channels are never turned down by the LFE, and no channel can exceed the ceiling.

## D94: the processor changes limiters by warming up the new one and crossfading; lookahead is one value per plugin
- **Decision:** each `apply` builds a whole new limiter and sends it through the handover (as D90). The audio thread copies the release state across (`inherit`), runs both on the same input until the new delay line has filled, then crossfades over 10 ms and returns the old one. Lookahead is the longest among the groups, and the view writes every limiter control of the lookahead to all groups. The delay line is sized for 5 ms, so no change allocates on the audio thread.
- **Alternatives:** changing the delay in place (a jump in the signal); rebuilding the chain for each change (100 ms of two whole chains); a lookahead per group (the channels would go out of time).
- **Reason:** no step in the output, also when the latency changes. Both sides hold their ceiling, so the mix holds the higher of the two.
- **Consequence:** when the latency changes, the two delays are mixed for 10 ms, which colours the sound that briefly.
- **Verified:** `tests/limiter.rs` in `oxitone-core` (the click test fails with the crossfade removed), `tests/limiter_no_alloc.rs`; live, the largest sample step across lookahead changes equals the sine's own slope.

## D95: true peak works inside the lookahead
- **Decision:** a 3-phase, 16-tap interpolator adds the three values between samples to the detector, and the gain is held 4 samples on each side of a peak. Its delay and that hold come out of the lookahead, so the latency does not change. With lookahead Off, true peak has no effect (the view says it needs lookahead).
- **Alternatives:** oversampling the audio path (several times the cost, and it changes the signal below the ceiling); adding the detector's delay to the latency (a latency that moves with a checkbox).
- **Verified:** measured with `ebur128`: within 0.1 dB of the ceiling for band-limited material; worst case on full-scale test signals −0.933 dBTP for a −1 dB ceiling, where it is over +1 dBTP without true peak.

## D96: the core's gain envelope smooths the distance to its target
- **Decision:** `Envelope` in `dynamics::ballistics` holds the D89 smoothing, and `Dynamics`, `Gate` and `Limiter` use it.
- **Alternatives:** a copy of the fix in each processor.
- **Verified:** `a_long_release_reaches_its_target` (it stopped at −20.046 dB instead of −20 on the previous code).

## D97: the output built-ins switch the limiter on
- **Decision:** `builtin_profiles` takes the pipeline kind. The output built-ins Music, Movie, Game and Voice have the limiter on; Game with lookahead Off; Flat and the input built-ins do not.
- **Alternatives:** leaving it bypassed everywhere until auto gain and the compressor exist (the built-ins' preamp already level-matches them, but Movie and Music boost the bass).
- **Consequence:** built-ins are written once (D63), so this reaches new installs only.

## D98: loudness is `ebur128` momentary blocks in our own 3 s window
- **Decision:** auto gain uses the `ebur128` crate in `Mode::M` (moves from a dev-dependency to a dependency), reads each 100 ms block's loudness and keeps the 30 block energies of the short-term window itself.
- **Alternatives:**
  - `ebur128-stream`: also allocates nothing and is cheaper on 8 channels, but rejects 16, 176.4 and 384 kHz, stops at 24 channels, only reports whole windows (silent blocks cannot be left out) and returns an error on non-finite input.
  - `ebur128` in `Mode::S`: every query sums 3 s of samples (192 µs at stereo, 3.2 ms at 8 channels and 192 kHz).
  - Our own SIMD K-weighting: probably much cheaper on many channels, but the plan allows it only if both crates fail.
- **Reason:** it works at every rate and layout, allocates nothing, and a block's loudness can be gated before it enters the window. Figures in `docs/performance.md`.

## D99: silence is left out of the window, and the gain slews towards the target
- **Decision:** a block at or under −60 LUFS does not enter the window, and the gain is frozen while blocks are silent. With at least 400 ms of sound in the window, the goal is target − loudness, between −30 dB and *Max boost*. The gain moves towards it at *Speed* dB per second in both directions, as a linear ramp across each segment; bypass takes it to 0 dB at 600 dB/s.
- **Alternatives:**
  - Silent blocks in the window: every pause pulls the loudness down, so the gain rises during it.
  - A faster cut than boost: it follows loud onsets sooner, but pumps on speech and film, and the limiter already holds the peaks.
  - Reusing `GainProcessor`: it ramps over one block, which gives no rate limit.
- **Reason:** pauses leave the level alone, and the rate is the one the control names.
- **Consequence:** after a quiet passage, a loud one stays boosted for up to |change| / *Speed* seconds; the limiter holds its peaks meanwhile.

## D100: one analyser and gain per channel group
- **Decision:** each group measures its own channels, with the sides weighted 1.41 (a rear pair too, in a layout without sides) and the LFE left out. A group with nothing to measure joins the first group that has. Disabled groups have no analyser.
- **Alternatives:** one gain for the whole device (keeps the balance between groups under any grouping).
- **Reason:** the plan asks for groups to be normalised separately; *Linked*, the default, keeps the balance.
- **Consequence:** with *By role* or *Individual* grouping, a quiet surround is raised towards the same target as the front.

## D101: auto gain hands over a whole engine, and carries its gain to a new chain
- **Decision:** each `apply` builds a new `AutoGain`; the audio thread takes over the gain and, where the channels are the same, the analyser and window (`inherit`), then returns the old one. The processor also publishes a *carry* flag next to its meters, and a chain built anew resumes from the last published loudness and gain.
- **Alternatives:** updating targets and groups in place (more message types); starting a new chain from 0 dB (a level jump on a reorder or rate change).
- **Reason:** the level holds through every change, and nothing allocates on the audio thread.

## D102: the view shows the input loudness and the gain of the first group
- **Decision:** two meter bars: input loudness in LUFS and the applied gain, the latter drawn from the middle (`MeterStrip.bipolar`), amber for a cut. Both read the first group.
- **Alternatives:** a pair of bars per group (more meter slots and layout for groupings that are rarely changed).

## D103: the Movie output built-in switches auto gain on
- **Decision:** auto gain is bypassed by default; the Movie output built-in enables it, at the defaults (−18 LUFS, 12 dB, 3 dB/s).
- **Alternatives:** every built-in (music dynamics between tracks and passages would change unasked).
- **Consequence:** built-ins are written once (D63), so this reaches new installs only.

## D104: auto gain measures the level before OxiTone Output's volume
- **Decision:** the output pipeline passes OxiTone Output's volume to the chain (`ChainController::set_source_volume`, then `PluginControl::set_source_volume`), and auto gain subtracts it from each block's loudness, the silence threshold included. The blocks around a volume change are dropped: each block counts only once the next one is complete with the same volume.
- **Alternatives:**
  - Measure what arrives: the gain undoes the volume (live, at 50 % the output stayed at −18 LUFS).
  - Apply the volume after the chain instead of in the sink: the limiter would see the level before the volume, and D64 and D92 would change.
- **Reason:** the volume keeps working, and the change stays inside auto gain and two pass-through methods.
- **Consequence:** the measurement runs 100 ms behind. A compressor (M14) with thresholds relative to the material needs the same value.

## D105: the compressor sits between auto gain and the limiter
- **Decision:** the default output order is …, Auto gain, Compressor, Limiter.
- **Alternatives:** before auto gain (its thresholds would meet whatever level the source has, and auto gain would measure and partly undo its work); after the limiter (make-up gain could exceed the ceiling).
- **Reason:** the thresholds meet material at a known loudness, and the limiter catches what make-up gain raises.

## D106: compressor changes hand new dynamics stages the old state
- **Decision:** each `apply` builds new `Dynamics` stages; the audio thread lets them `inherit` detector, sidechain and gain state and returns the old ones. A stage takes the list of its group's channels, so it can be regrouped without copying audio. On bypass, reduction and make-up leave at 5 ms, and a settled stage with a unity curve does no work.
- **Alternatives:** warm up and crossfade, as the limiter does (needed there because the lookahead moves the audio; here only the gain changes, and two compressors crossfading would pump); reset (a level jump).
- **Reason:** the gain moves from where it is to the new value through the same smoothing as programme changes.
- **Consequence:** a chain rebuilt for a new sample rate starts from no reduction; a reorder is covered by the D76 warm-up.

## D107: the compressor takes the volume out of the detected level
- **Decision:** the detector's level is referenced to OxiTone Output's volume (`Dynamics::set_reference_db`), using the value D104 already passes to the chain, held above −60 dB. Meters and the curve's dot show that level.
- **Alternatives:** moving every threshold with the volume (the same result, with the view and the meters needing the volume too).
- **Reason:** *Threshold* means a level of the material at every volume.

## D108: auto make-up comes from the curve, and arrives no faster than the reduction
- **Decision:** auto make-up is what the static curve takes at −18 dBFS. The make-up gain is smoothed over the attack time, plus the RMS window with the RMS detector, and at least 5 ms.
- **Alternatives:** make-up from the measured average reduction (it moves with the programme, which undoes the compression); the full static reduction at 0 dBFS (much louder, and over full scale with the limiter off).
- **Reason:** a fixed gain that keeps a typical level where it was, and switching on does not raise a loud signal before the reduction is there.

## D109: Amount is a curve preset over plain settings
- **Decision:** *Light* (−20 dB, 2:1, 8 dB knee), *Medium* (−26, 3:1, 8) and *Strong* (−32, 5:1, 10) set threshold, ratio and knee; the view derives the lit button from those values and shows *Custom* otherwise. Attack 10 ms, release 200 ms, sidechain 80 Hz, RMS and auto make-up are the defaults. The meters and dot show the first channel group, as auto gain's do (D102).
- **Alternatives:** storing the amount beside the values (two sources of truth that Advanced edits pull apart).

## D110: the Movie and Voice output built-ins run the compressor
- **Decision:** both switch it on at *Medium*; the other built-ins leave it bypassed.
- **Alternatives:** every built-in (it narrows the dynamics of music unasked).
- **Consequence:** built-ins are written once (D63), so this reaches new installs only.

## D111: noise reduction runs RNNoise 0.2
- **Decision:** RNNoise 0.2 with its embedded model, always at full network size.
- **Alternatives:** the last pre-0.2 code and model (commit `1cbdbcf1`, named upstream as better on keyboards); `nnnoiseless` 0.5, a Rust port of the old model.
- **Reason:** measured on six sentences with 2 s gaps mixed with an air conditioner (MS-SNSD; no recording labelled as a fan was reachable, and it is 16 kHz), keyboard typing (ESC-50) and typing (MS-SNSD), at 15, 5 and −5 dB SNR. 0.2 lowered the noise between words by 8 to 77 dB against 6 to 47 dB for the others, kept the speech level within 1.2 dB against up to 2.4 dB, and scored the same or higher SI-SDR on all nine mixes. The keyboard regression reported upstream did not show on these clips.
- **Cost:** per 10 ms frame and channel, 68–72 µs with AVX2 (108 µs on SSE2), against 107–114 µs for the old code and 44–45 µs for `nnnoiseless`. Its built-in delay is 20 ms, against 10 ms.

## D112: RNNoise is built from vendored sources
- **Decision:** `oxitone-rnnoise-sys` compiles the sources of the official 0.2 release tarball, model included, into a static library with hand-written bindings. The SSE4.1 and AVX2 kernels are built with their own flags and picked at run time.
- **Alternatives:** a system `librnnoise` (not packaged by every target, and often the old model); downloading the tarball at build time (builds would need the network); `bindgen` (six functions do not need it).
- **Reason:** no new runtime dependency, reproducible offline builds, and one binary for every x86-64 CPU. The repository grows by 5 MB. RNNoise's BSD licence ships with each package.

## D113: fixed blocks of 10 ms, resampled only off 48 kHz
- **Decision:** samples are gathered into blocks of the shortest duration that is a whole number of frames at both rates (10 ms; more for rates such as 22 050 Hz) and played one block later. Away from 48 kHz, `rubato`'s FFT resamplers convert each block up and back.
- **Alternatives:** processing a frame as soon as a quantum completes it (the delay then depends on the quantum, so it cannot be reported before audio runs); sinc resamplers (slower for the same ratios).
- **Reason:** the delay is constant for any quantum: 1440 frames at 48 kHz (block 480 plus the network's 960), 1764 at 44.1 kHz. The cost is one block of extra delay when the quantum is a multiple of 480.
- **Consequence:** the workspace's minimum Rust version is 1.87, which `rubato` 5 needs (it was 1.85).

## D114: Strength mixes with a delayed copy at 48 kHz
- **Decision:** each channel keeps its last two input frames and mixes them with the network's output, ramping a Strength change over one frame.
- **Alternatives:** mixing at the device rate (needs a second delay line and lines up less exactly with the resamplers); the network's internal gain floor (not exposed).
- **Reason:** dry and wet line up to the sample, so intermediate strengths do not comb.

## D115: noise reduction sleeps while bypassed and warms up when switched on
- **Decision:** bypassed, the plugin does no work and reports no latency. Switching on runs it unheard for twice its delay, then crossfades over 10 ms; switching off crossfades to the undelayed input. The states live as long as the chain, so edits keep what the network has learnt.
- **Alternatives:** running it while bypassed (about 1.5 % of a core for stereo, for nothing); crossfading at once (the first 30 ms would be silence).
- **Consequence:** every input chain builds the states, even bypassed (0.4–0.7 ms stereo, on the control side).

## D116: voice activity is only a meter
- **Decision:** the highest speech probability over the channels in the last block is shown in the plugin's view. Nothing else reads it.
- **Alternatives:** feeding the noise gate or the microphone auto gain from it through a side channel between processors.
- **Reason:** the plan asks for that only if a listening test shows a gain over level detection, and there has been none.

## D117: noise reduction is first in the input chain
- **Decision:** input only, before the noise gate, bypassed by default, with one setting, *Strength*, at 100 %.
- **Reason:** the gate, equalizers and later dynamics then work on a clean signal. Output profiles keep its section unchanged.

## D118: a pipeline can have its own defaults for a plugin
- **Decision:** the input chain runs auto gain, the compressor and the limiter after the equalizers. `Registry::set_default_settings` gives a pipeline its own starting values for a plugin, which the controller and the views use wherever a profile holds none.
- **Alternatives:** writing the voice values into the *Microphone* profile only (enabling a plugin in any other input profile would then start from the output's values); separate "mic" plugins (duplicate code, and two ids for one effect).
- **Reason:** one plugin and one settings type, with the difference in one place in the registry.
- **Consequence:** a settings section that leaves fields out still fills them from the plugin's own defaults. OxiTone always writes every field.

## D119: voice defaults
- **Decision:** auto gain: a new *Voice* target of −20 LUFS, *Max boost* 24 dB, *Fast*. Compressor: *Medium* with the sidechain high-pass at 100 Hz. Limiter: its own defaults (−1 dB, 2 ms).
- **Alternatives:** *Normal* (−18 LUFS) with no new target (2 LU over what was asked for); the output's 12 dB *Max boost* (a talker at −40 dBFS needs about 21 dB).
- **Reason:** measured with recorded speech, see the M16 results in `docs/plan.md`.
- **Consequence:** older builds do not know the *Voice* target; they keep the section unchanged and use their defaults.

## D120: the gate tells the chain which channels it holds closed
- **Decision:** `Processor::gated_channels` returns one bit per channel closed at any time during the block, and `Chain` passes the collected bits to each later processor. Auto gain holds a group whose measured channels are all gated, and measures only blocks heard with the gate open throughout.
- **Alternatives:** the silence threshold alone (a gate with a shallow range leaves room noise above −60 LUFS, which auto gain then turns up by over 17 dB); shared atomics between the two plugins (needs wiring at build time and says nothing about chain order).
- **Reason:** no allocation, no shared state, and only plugins behind the gate hear of it, whatever the order.
- **Consequence:** channels past the 64th rely on the silence threshold. Noise reduction's voice activity is still not used (D116).

## D121: the Microphone built-in
- **Decision:** an input-only built-in with noise reduction, the gate, auto gain, the compressor and the limiter on, at the input defaults, and a flat graphic EQ.
- **Alternatives:** switching these on in the input pipeline's *Voice* built-in (it would no longer match the output's, and it carries a tone curve).
- **Consequence:** built-ins are written once (D63), so only new installs get it.

## D122: our auto gain stays; no AGC2
- **Decision:** `webrtc-audio-processing` is not added.
- **Reason:** recorded speech at −40 and −15 dBFS came out at −20.6 and −20.3 LUFS against a −20 LUFS target, and the gain did not move in pauses, so there is no shortfall for it to make up. The compressor's automatic make-up (+1.3 dB at the target) stays within the tolerance.
- **Consequence:** not judged by ear on a real microphone.

## D123: the first enabled plugin is selected by default
- **Decision:** at start-up, on activating a profile and on switching tabs, the first plugin that is on, in the profile's processing order, is selected, or none if all are off. With no selection the settings area is empty.
- **Alternatives:** the first plugin of the default order, whether on or off; keeping the selection across profile and tab switches.
- **Reason:** "Hide disabled" keeps the selected plugin listed, so a disabled plugin selected without the user picking it would always show.

## D124: oxitone-stems stays outside the workspace while it is a study
- **Decision:** `crates/oxitone-stems` has its own `Cargo.lock` and is excluded from the workspace. CI checks it in its own steps, without engines.
- **Alternatives:** a workspace member (adds about 3600 lines to the app's lock file, and its Rust 1.92 applies to a workspace that promises 1.87).
- **Reason:** nothing about the app changes unless the answer to M17 is go.

## D125: the network of demucs-core is called directly
- **Decision:** `BurnEngine` loads `HTDemucs` from `demucs-core` at commit `9f156d0` and calls its `forward`, with our own code around the transforms. Tensor names get the prefix `demucs-core` expects when the file is read.
- **Alternatives:** patching its `Demucs` type, which pads every window to 7.8 s (needs a fork or an upstream change).
- **Reason:** the network takes any length already, so no fork is needed, and ONNX Runtime can share the transforms.
- **Consequence:** the first and last samples of a window do not come back, because the model drops the border frames; the official code does the same. A lookahead of any useful length covers it.

## D126: OxiTone offers both CUDA and Vulkan, and the GPU comes before the CPU
- **Decision** (user): both GPU engines are options for the user to choose from, whatever the measurements say. CUDA's small numeric difference is noted next to the option. The CPU is the fallback.
- **Alternatives:** Vulkan alone (it passes the 1e-3 limit and covers AMD); CUDA alone (over twice as fast at 5 s, but up to 3.1e-3 off, Nvidia only).
- **Reason:** in audio the ear decides, not the number. The GPU is faster than the CPU here and spreads the load better.
- **Consequence:** CUDA needs the toolkit's `libnvrtc` and headers on the user's machine, so it can only be offered where they are found. Its first start takes minutes of tuning, so its caches must be kept.

## D127: Burn runs with autotune, without its `DoubleUnit` matmul
- **Decision:** `burn-cubecl` 0.20.1 is patched to leave `Strategy::DoubleUnit` out of the kernels autotune chooses from (`crates/oxitone-stems/patches`).
- **Alternatives:** no autotune (correct, but about seven times slower); pinned autotune results (specific to one card and driver); a newer Burn (not tried, and `demucs-core` pins 0.20.1).
- **Reason:** on an RTX 3080 Ti under Vulkan that kernel gives wrong results: up to 0.24 off at 7.8 s and 0.009 at 2 s. Excluding it alone brings every window below 4e-6 with no loss of speed.
- **Consequence:** autotune picks by speed and never checks the output, so another card may meet another faulty kernel. The engine needs a self-test against a known result before its output is used. The fault is not reported to Burn (user).

## D128: no f16, no fusion, no Burn on the CPU
- **Decision:** the GPU engines run in f32 with autotune and without fusion. Burn's CPU backends are dropped.
- **Reason:** f16 gives NaN on both GPU engines at every window. Fusion made Vulkan slower. NdArray needs over 20 s and `cpu` over 100 s for a 2 s window.

## D129: 5 s window and 0.1 s lookahead; the hop follows the engine
- *Changed for CUDA by D178.*
- **Decision:** hop 0.25 s for CUDA, 0.5 s for Vulkan and 1.05 s for the CPU with ONNX Runtime, with 70 % of the hop reserved for the pass. The delay is then 0.53, 0.95 and 1.9 s.
- **Alternatives:** 7.8 s (about 1 dB better, Vulkan's delay grows to about 1.5 s); 3 s (2.5 dB worse; on the CPU the delay falls to about 1.1 s).
- **Reason:** the shortest delay before quality falls off: a 5 s window loses 3.7 dB on average against offline separation, a 3 s window 6.2 dB. The 99th percentile pass stays below 70 % of the hop on the measured machine.
- **Consequence:** calculated from pass times, not measured in a stream. Other machines need the calibration planned for M18. The user listened to the clips and agreed with these settings.

## D130: ONNX Runtime on the CPU, and no engine loads at start-up
- **Decision:** the CPU fallback runs on ONNX Runtime. The app never loads an engine, its library or the model when it starts: that happens in the background once the plugin is switched on, while the original keeps playing.
- **Alternatives:** OpenVINO (17 % shorter passes on the bare network, a calculated delay of about 1.3 s against 1.9 s, and 2 GB less memory, but 175 MB of libraries, made first for Intel's CPUs, and not wired up).
- **Reason:** the user has no preference and asked to weigh maturity, delay and start-up. ONNX Runtime is the more widely used from Rust (13.1 million recent downloads of `ort` against 0.6 million of `openvino`), is not tied to a CPU vendor, and is verified in our code at every window. Both start in about 1 s.
- **Consequence:** `ort` 2.0 is still a release candidate, so its version stays pinned. If the CPU delay matters more later, ONNX Runtime can also run models through OpenVINO; that was not tried.

## D131: all six stems can be removed, piano included
- **Decision** (user): piano removal stays, whatever the listening test says.
- **Alternatives:** leaving it out if it sounds too weak (upstream calls the model's piano poor).
- **Reason:** flexibility; the user judges by ear.
- **Consequence:** the listening test no longer decides which stems exist, only the defaults.

## D132: the separation settings are user parameters
- **Decision** (user): what affects Demucs is a setting, with D129's values as defaults.
  - For the plugin: engine, window (up to the trained 7.8 s), hop, lookahead, crossfade, and *shifts* (Demucs' own option: average several passes over shifted audio, which costs that many times the time).
  - Per instrument: how much of the stem is removed, from none to all, instead of a switch.
- **Alternatives:** fixed values from calibration; an on/off switch per stem.
- **Reason:** machines and ears differ, and quality trades against delay.
- **Consequence:** the model itself has no settings per instrument; the amounts act on its finished stems, so they are gain ramps without a new pass. The other settings change the delay or restart the engine, and a new window means tuning the GPU again. The UI shows the resulting delay and says when the machine cannot keep up. Precision is not offered, because f16 gives NaN (D128).

## D133: Burn's patched crates live in the repository
- **Decision:** `crates/oxitone-stems/vendor` holds `burn-cubecl` 0.20.1 without the `DoubleUnit` matmul (D127) and `cubecl-wgpu` 0.9.0 with a store for compiled kernels (D134), used through `[patch.crates-io]`. `patches` shows the changes as diffs.
- **Alternatives:** patching a copy while building (M17's way: CI and the app could not do it); forks on GitHub (more repositories to keep); a newer Burn (0.22.1 exists, was not tried, and `demucs-core` pins 0.20.1).
- **Reason:** it builds anywhere with plain `cargo build`, and offline.
- **Consequence:** `[patch]` only counts in the workspace that is built, so the app needs the same lines in M19. The self-test (D138) refuses the engine if they are missing.

## D134: compiled Vulkan kernels are kept on disk
- **Decision:** the patched `cubecl-wgpu` stores each kernel's SPIR-V in the cache folder.
- **Alternatives:** Burn as it is, whose first pass took 20 s at every start.
- **Reason:** 13 s of those 20 went into compiling 138 kernels again and 8 s into the driver building pipelines. Only 38 of the 138 came out identical in two runs, so the driver's own cache missed the rest. With the store, the first pass takes 0.3 s.

## D135: a stream is a set of rings addressed by absolute position
- **Decision:** the audio thread writes the input into a ring of atomics and reads the delayed original from the same ring. The worker writes finished stems into a second ring. Both sides address frames by their position in the stream. One `eventfd` write per hop wakes the worker, which runs at nice 10 (user: low priority).
- **Alternatives:** queues (they fill up or run dry when the worker is late, and then the delay changes); a real-time worker (it would compete with the audio thread for no gain, since it mostly waits for the card).
- **Reason:** the delay is a constant by construction, and a late worker only leaves old positions behind. After a stall it catches up in one pass.
- **Consequence:** new settings start a new set of rings, filled from the worker's history, and the audio thread crossfades to it over 50 ms. A new engine or window plays the original while it loads. Under full CPU load the worker does come late, on CUDA too.

## D136: what the delay consists of
- **Decision:** delay = hop + lookahead + 70 % of the hop for the pass + resamplers + a 10 ms fade + the largest block. Hop and lookahead are rounded to resampler blocks of 13.3 ms. The crossfade between hops lies inside the lookahead and adds nothing.
- **Alternatives:** the crossfade after the lookahead (about 0.1 dB better, 50 ms more delay).
- **Reason:** the stems' end is known one fade ahead, so a late worker fades to the original instead of being cut off.
- **Consequence:** the defaults give 582 ms on CUDA, 1013 ms on Vulkan and 1942 ms on the CPU at 48 kHz, more than D129 calculated without resamplers, rounding and fade. The crossfade can be no longer than the lookahead.

## D137: the calibration times the running stream
- **Decision:** `calibrate` times the next 100 passes of the stream and changes to the shortest hop whose 99th percentile pass stays below 70 % of it. Without it, D129's hops apply, and `TooSlow` reports when they do not fit.
- **Alternatives:** a benchmark before the stream starts (passes back to back run at other clocks than passes with pauses between them).
- **Reason:** it measures what will run, next to whatever else uses the card.
- **Consequence:** it takes 100 hops, and a busy moment during it lengthens the hop.

## D138: an engine is tested against stored stems before it is heard
- **Decision:** after loading, an engine separates a synthetic signal, and sums of its stems are compared with those of the official code, stored for each of the four windows. Over 5e-4 the engine is refused. Windows are 2, 3, 5 and 7.8 s and nothing between.
- **Alternatives:** comparing with the CPU engine (needs ONNX Runtime and seconds more); any window (nothing to compare with, and autotune chooses kernels per size).
- **Reason:** D127's faulty kernel gives 3.0e-3 at 2 s and 1.8e-3 at 7.8 s, sound engines at most 1.5e-4.

## D139: engines are chosen at run time, and their caches belong to the app
- **Decision:** one build holds CUDA and Vulkan. CUDA is opened only once its toolkit, headers and `libnvrtc` have been found, and otherwise returns an error. The app names a cache folder for Burn's results and CUDA's kernels. `prepare_environment` must be the first call in `main`, because it sets the variables Nvidia's libraries read. It loads nothing.
- **Alternatives:** a build per engine; Burn's default cache folders, which lie in the working directory or are off.
- **Consequence:** on the RTX 3080 Ti the first start with empty caches took up to 9 minutes on CUDA and 1.5 on Vulkan, per window. The original plays meanwhile.

## D140: a new Vulkan engine runs 30 hops before it is heard
- **Decision:** after loading on Vulkan, the stream runs at its normal pace for 30 hops, 15 s at the default hop, while the original still plays. The worker reports `Settling`, then `Running`.
- **Alternatives:** 30 or 60 passes back to back while loading (the slow passes still came in the stream in some starts); heard at once (3 to 4 late hops at most starts); a hop over 0.9 s to cover it; a higher priority for the worker (no effect). The driver documents no switch for it.
- **Reason:** Nvidia's driver analyses running kernels on a thread of its own (`[vkrt] Analysis`) and compiles them again. Once per start, some passes then take up to 0.67 s instead of 0.29 s. That was at pass 17 to 20 from the third start of a program on, around the 50th at its second and the 80th at its first.
- **Consequence:** the first two starts after an update can still fade to the original for about two seconds; covering them would take a wait of 45 s. Found on one driver (620.70.10) with one card. Other cards wait the 30 hops too, probably for nothing.

## D141: the CPU's network ships without its weights
- **Decision:** the crate holds the ONNX graph per window without weights, 116 to 209 KB each compressed. They are filled from the same downloaded safetensors file the GPU engines read.
- **Alternatives:** hosting complete ONNX files (over 100 MB per window, and weights are not to be shipped); exporting on the user's machine (needs Python and PyTorch).

## D142: up to four shifts, off by default
- **Decision:** 1 to 4 passes per hop over shifted audio.
- **Reason:** in a simulated stream two passes gave about 0.5 dB and four about 1.1 dB on average, but some stems became worse. Each multiplies the time per hop.
- **Consequence:** measured on 15 s of two tracks, and not listened to.

## D143: the app has to unwind on panics
- **Decision:** the worker catches panics and reports them as `Failed`, while the original keeps playing.
- **Reason:** Burn panics where it could return an error, such as when the card is lost or its memory is full.
- **Consequence:** the app is built with `panic = "abort"` today. M19 has to change that or move the worker into a process of its own.

## D144: AMD and Intel GPUs are untested, and prepared for contributors
- **Decision** (user): the project has one GPU, an RTX 3080 Ti, and an Intel CPU. Stem removal on AMD and Intel GPUs is documented as untested. M20 prepares what can be prepared without such a card, so that someone who has one can continue. Streaming next to a game or a video is out of scope.
- **Alternatives:** offering Vulkan on Nvidia only (shuts out cards that may well work); leaving the topic undocumented; renting a machine with an AMD card (not asked for).
- **Reason:** the Vulkan engine contains nothing made for one vendor, and the self-test (D138) refuses an engine that calculates wrongly, so on a card where it goes wrong the original should simply keep playing. A driver that hangs is a risk the self-test cannot rule out.
- **Assumptions until someone measures:** AMD cards run the Vulkan engine through Mesa's RADV. The 30 unheard hops (D140) stay for every vendor. The default hop fits a card about as fast as the RTX 3080 Ti; slower ones need `calibrate`. Autotune may choose a kernel on them that no one has checked (D127).

## D145: Burn's Candle backend is replaced by an empty crate
- **Decision:** `crates/oxitone-stems/vendor/burn-candle` is an empty crate that stands in for the real one through `[patch.crates-io]`. Building it is an error.
- **Alternatives:** dismissing Dependabot's alerts (user: no); waiting for a newer `candle-core` (0.9.2 asks for `zip` 7, the fixes are in 9.0.5, and Burn 0.20.1 is pinned, D133); patching `candle-core` to take the newer `zip` (more code to keep, for something that is never built).
- **Reason:** Cargo locks optional dependencies even when nothing builds them. This one brought in `zip` 7.4.0 with five known vulnerabilities. No engine used it.
- **Consequence:** 19 packages fewer in the lock file, and no other version changed. The app needs this line too in M19, or the alerts return with its own lock file.

## D146: the stems crate joins the app's workspace
- **Decision:** `crates/oxitone-stems` is a workspace member with one lock file, and the three `[patch.crates-io]` lines moved to the root `Cargo.toml`. `.cargo/config.toml` sets `CUDARC_CUDA_VERSION=13010` for every build. The app states Rust 1.95 and the stems crate 1.92; the other crates keep 1.87.
- **Alternatives:** a path dependency on a crate outside the workspace (two lock files that drift apart); the variable in every CI file and script (a build started by hand would fail on a machine with a newer toolkit).
- **Consequence:** every build of the app compiles Burn, CubeCL and `ort`. The binary grows from 24.7 to 55.0 MB, and a release build from clean takes about twice as long. D124's separation is over.

## D147: one host owns the engine, chains only borrow it
- **Decision:** `StemHost` is created once in `main` and owns the only worker and engine. A chain gets a `StemProcessor` that shares the audio-side state with its siblings. While a reorder runs two chains side by side, the old one feeds the rings and plays, and the new one follows: it takes the same stems, and its own input replaces the old chain's as it is faded in.
- **Alternatives:** an engine per chain (loads for seconds, twice the card memory); handing the engine from the old chain to the new (a gap, and nothing to hand back if the order changes again at once); keeping it in a global.
- **Reason:** `instantiate` runs for every new rate, layout and order, and a first start takes minutes.
- **Consequence:** `Processor::begin_overlap` is new: a chain tells its processors that the previous chain runs on the same input. Only this plugin uses it. The pipeline tells the controller when it is switched off (`ChainController::release`), because a chain that is merely replaced says nothing about whether the engine is still wanted.

## D148: the worker thread stays, the engine goes
- **Decision:** the worker starts when the plugin is first switched on, and then sleeps for the rest of the program. Bypassing unloads the engine and frees the rings.
- **Alternatives:** the engine in a process of its own, which would give back everything (audio over shared memory and a second program to package, for 1 GB while bypassed); ending the thread at each bypass (it cannot be interrupted while an engine loads, so a quick off and on would leave two, or block the UI until the first ends).
- **Consequence:** CUDA keeps 256 MiB on the card for its context until the program ends. On Vulkan about 1 GB stays: Nvidia's driver compiles the running kernels again (D140) and keeps the result with the device, which CubeCL never closes. Neither grows with repeated use. CubeCL's cleanup has to be called twice, because it frees what is queued before it queues its pools, and `malloc_trim` returns what glibc held back.
- **Consequence:** on exit the program calls `_exit` once everything is saved and the graph is torn down, if the worker was ever started. It may be tuning for minutes, and the drivers' exit handlers must not run beneath it.

## D149: the delay is there as soon as the plugin is on
- **Decision:** while the plugin is on, every channel is delayed by what the settings give, whether the engine runs, loads, fails or has no model. On switching on, the live music plays until the delay line has filled, and then crossfades to the delayed one within 50 ms. Bypassing crossfades back.
- **Alternatives:** delaying only once the engine runs (the delay would jump some time after the switch, and video would lose step without the user having done anything); silence while the line fills.
- **Consequence:** the last second or so before switching on is heard twice, and switching off skips as much.

## D150: panics end the program, except on the engine's threads
- **Decision:** the app unwinds. A hook prints every panic and then aborts, unless the thread is the worker or was started by it. Those are recognised by the kernel's thread name, which a new thread inherits from the one that starts it.
- **Alternatives:** `panic = "abort"` with the worker in a process of its own (audio over shared memory, a second program to package, for one failure mode); a flag in thread-local storage (not inherited by the threads Burn starts).
- **Reason:** D143. Without the hook, a panic on the PipeWire thread would leave a window without audio.
- **Consequence:** a thread that Burn starts under a name of its own would end the program if it panicked. None was seen with CUDA, Vulkan or ONNX Runtime; the ones with other names belong to the drivers.

## D151: amounts belong to channel groups, everything else to the plugin
- **Decision:** each group has its own six amounts. Engine, window, hop, lookahead, crossfade and shifts are taken from the first group, and the view writes them to all groups.
- **Alternatives:** an engine per group (D147); a separate place for settings that are not per group (a change to the profile format for one plugin).

## D152: more than two channels are separated in pairs
- **Decision** (user: process them all): left and right channels of the same name go through the network together, and channels without a partner go through as mono. That is one pass each, so 5.1 takes four. The hop in the settings is per pass and is multiplied by their number.
- **Alternatives:** front channels only (user: no; the centre of a film holds the voices); a downmix (its stems cannot be taken out of the separate channels); the same hop for any layout (too slow for everything but stereo).
- **Reason:** the network takes exactly two channels.
- **Consequence:** a single change of settings holds for headphones and for a 5.1 receiver, but the delay in 5.1 is longer. See `docs/performance.md`.

## D153: the longest block is 2048 frames
- **Decision:** the delay leaves room for blocks of 2048 frames, PipeWire's default largest quantum. Longer blocks are played as several.
- **Alternatives:** the 8192 frames the filter prepares for (170 ms more delay for a case that hardly occurs); 1024 (late whenever a player asks for more).
- **Consequence:** the default delays are 21 ms longer than M18 measured with blocks of 1024.

## D154: Vulkan is the default engine
- **Decision:** a new profile names Vulkan. CUDA is offered only where the toolkit is found, and a profile that names an engine this machine does not have keeps it, shown as not available. Changing the engine sets that engine's default hop.
- **Alternatives:** choosing by what is found (a profile copied to another machine, or a toolkit removed, would change its meaning silently).
- **Reason:** Vulkan needs nothing but the driver, and its numbers are the closest to the official code's (D126).

## D155: the model is downloaded on a click
- **Decision** (user): a button downloads the file from its author's page at a fixed revision with `ureq` and rustls, on a thread of its own. It is written next to its destination, checked for size and SHA-256, and only then given its name. The text next to the button says where it comes from and that the licence is unclear and probably non-commercial.
- **Alternatives:** instructions for the user to follow; bundling (user: never); `curl` as a subprocess (not on every system); Slint's or the desktop's HTTP (neither exists).
- **Consequence:** OxiTone opens a network connection for the first time, and only on that click. The model is in `~/.local/share/oxitone/models`.

## D156: the packages carry ONNX Runtime
- **Decision** (user): `packaging/fetch-onnxruntime.sh` downloads Microsoft's build of 1.32.0, checked against a stored hash, and all three packages install it in `lib/oxitone` next to `bin`, with its licence and notices. The app finds it relative to its own path; `ORT_DYLIB_PATH` still wins.
- **Alternatives:** the distribution's package (Debian and Fedora ship other versions, AlmaLinux none); linking it (a build from source); another download button.
- **Consequence:** 35 MB more installed. It needs glibc 2.28, less than the AppImage's 2.34. A build started with `cargo run` has no CPU engine unless `ORT_DYLIB_PATH` is set.

## D157: the number of stems follows the model, the amounts stay six
- **Decision:** `Model` (`htdemucs_6s`, the default, or `htdemucs`) belongs to the settings. The rings, the network's outputs, the self-test and the ONNX graphs take their number of stems from it. The amounts are always six, on the audio thread and in the profile. The model is one value for the whole plugin (D151), and a profile without one means six stems, so the version of the settings stays 1.
- **Alternatives:** amounts per model (switching would lose or duplicate vocals, drums, bass and other); a type parameter for the number of stems (two copies of the stream, and the model is chosen at run time).
- **Reason:** `htdemucs` gives drums, bass, other and vocals, which are the first four of `htdemucs_6s` in the same order. The audio thread therefore only needs to know how many stems the ring holds.
- **Consequence:** the amounts for guitar and piano are kept, unused and unseen, while four stems are chosen. An engine is loaded anew exactly when its kind, model or window changes (`EngineSpec`), always after the previous one is gone (D147).

## D158: each model is a download of its own
- **Decision:** D155 applies to each model separately: its own file, source, fixed revision, size, SHA-256, licence note, progress and failure. A download goes on when the user looks at the other model. The file is named after the model.
- **Alternatives:** both at once (84 MB more for people who never use it); one list of downloads in the Settings (away from the message that a model is missing).

## D159: "Restore defaults", and the hop when the model changes
- **Decision:** the button puts window, shifts, hop, lookahead and crossfade back to `Settings::new(engine, model)`, and leaves engine, model and amounts. Changing the model keeps every setting, except that a hop still at the old model's default moves to the new one's.
- **Alternatives:** also resetting engine and model (they are choices about the machine and the music); resetting everything when the model changes, as a change of engine resets the hop (a calibrated hop would be lost although the models differ by less than 20 %).
- **Reason:** both models have the same defaults on every engine today: with four stems at 5 s, a pass takes 102 ms on CUDA, 268 ms on Vulkan and 656 ms on the CPU, and the default hops allow 175, 350 and 735 ms.

## D160: information is behind an icon, not beside the control
- **Decision** (user): in the stem removal view, explanations are tooltips of a small "i" next to the control. That includes where a model comes from and its licence, next to Download. States and failures stay visible as text.
- **Alternatives:** captions below the controls, as before (user: never); a help page (the manual is one, but it is not next to the control).
- **Consequence:** `ui/info.slint` can be used by any view; the captions in other views are unchanged. A tooltip needs a pointer. Screen readers get its text as the icon's description.

## D161: what trades quality, delay or load and is not a setting
Window, shifts, hop, lookahead and crossfade are settings (D132). The rest of the code was searched for anything else of the kind. None of it became a setting:
- **A pass may take 70 % of the hop** (`PASS_SHARE`, D136). It is a margin against late hops and does not touch the separation. Hop and Calibrate cover the same ground, and a smaller margin fails only later and at random.
- **The fade to the original when a pass is late, 10 ms.** Shorter clicks. It costs 10 ms of a delay of 600 or more.
- **The resampler's block, 13.3 ms.** A shorter one costs treble in the stems, for a few milliseconds.
- **The longest block, 2048 frames, 43 ms** (D153). A smaller one drops out when a player asks for more.
- **The crossfade lies inside the lookahead** (D136). Outside it, the same delay would buy about 0.1 dB; the lookahead setting buys it as well.
- **How far shifted passes are displaced, up to 0.5 s.** The official value.
- **Windows of 2, 3, 5 and 7.8 s and nothing between.** The self-test has stored results only for these (D138).
- **32-bit floats.** 16-bit gives NaN (D128).
- **The threads of ONNX Runtime, one per physical core.** They do not change the result, and fewer make each pass longer; a longer hop or a shorter window is what lightens the load.
- **30 unheard hops on Vulkan** (D140) and **the worker's nice level of 10.** Start-up and scheduling, not quality.
- **Surround channels separated in pairs** (D152, user).

## D162: the audio thread reports a new graph rate over an `eventfd`
- **Decision:** the process callback compares the graph's rate with the last one. Only when it differs does it store it and write to an `eventfd`, which the PipeWire main loop waits for like for any of its descriptors. The main loop then prepares the chain. One descriptor serves both pipelines. It is the only thing that starts a chain for a new rate; the reconciliation no longer looks at the rate.
- **Alternatives:** `pw_loop_signal_event` (the same system call, but its handle in `pipewire-rs` is tied to the loop's thread); `pipewire::channel` (locks and allocates); `spa_loop_invoke` (copies into a queue shared with others); following the driver node's `Format` or the `clock.force-rate` metadata (tells what was asked for, not what the filter runs at, and the two pipelines can differ); reading the atomic once more after some time (a timer).
- **Reason:** under PipeWire 1.6 a change of rate does pause and restart the filter, and each change of state asks for a reconciliation. That one runs before the first cycle at the new rate, so it found the old rate, and every chain came one change too late.
- **Consequence:** a deviation from "no system calls on the audio thread": one `write` of 8 bytes per pipeline and change of rate, and none otherwise. It cannot block. The stream of stem removal does the same once per hop (D135).

## D163: Burn's `ordered_double` matmuls are left out as well
- **Decision:** the patch to `burn-cubecl` (D127, D133) also removes the four `OrderedDouble` strategies (`mma` and `cmma`, 4 and 8 rows) from the kernels autotune chooses from.
- **Alternatives:** leaving out only `mma` with 8 rows, the one first suspected (three of the four were caught giving wrong stems); only tuning again (D165), which at 3 s fails about two times in three; keeping the family for the sizes where it was right (nothing says which those are on another card).
- **Reason:** on CUDA it is wrong for products of 1024 or 2048 by 64 with 64 by 1024, and there it is as fast as the right ones, so chance decides. 21 of 34 fresh tunings were refused with it and none of 24 without it. No engine became slower (`docs/performance.md`, "Bad tunings on CUDA").
- **Consequence:** existing choices of matmul are made again. Vulkan never tried these kernels on the RTX 3080 Ti. The fault is not reported to Burn.

## D164: every engine, model and window has a tuning of its own
- **Decision:** `burn-cubecl` gets `set_tune_scope`, which puts the tuning in a folder such as `cuda-htdemucs_6s-220500` below the device's. It is set before an engine is loaded.
- **Alternatives:** one tuning for all, as before; a new cache folder per window (Burn reads its configuration once per process); a fallback to another kernel in `cubecl-runtime` (one more crate to keep).
- **Reason:** Burn rounds the sizes in its keys, so a choice made for one window is used for another. A tuning made at 3 s always chose a convolution that cannot run at 5 s, and the engine panicked.
- **Consequence:** the self-test (D138) covers exactly the choices that will be used. Every tuning made before is made once more, per model and window, from the kernels already compiled. The old files stay in the cache unused, about 2 MB.

## D165: a bad tuning is made anew, at most twice
- **Decision:** if an engine fails its self-test or panics while it starts, its tuning is deleted and made again, up to two times. The number is kept in `retunes` in the cache folder until a start succeeds. The compiled kernels are kept. Lack of memory, a missing card and a missing or damaged model do not count.
- **Alternatives:** no second try (an unknown fault on another card would need the cache deleted by hand); counting only within one start (a card that calculates wrongly would tune at every start).
- **Reason:** D163 and D164 remove the two known faults. This is for those nobody has met yet.
- **Consequence:** a card that really calculates wrongly is refused after three attempts, and at once at later starts. A panic with another cause, such as a lost device, can use up the attempts too; deleting the cache folder, or one successful start, gives them back.

## D166: a contributor's report is one command, and each part of it a process
- **Decision:** `stems-bench report` lists the cards, starts the engine twice at every window, streams for 60 s, and calibrates in a second stream. Every part is a new process of the same program, with one cache folder that is empty at first and belongs to the report, the driver's own cache included. What the parts print goes to the screen and into one text file line by line, without user name, computer name and folders. Nothing is sent.
- **Alternatives:** everything in one process (a later start would not be a real one, and a crash in the driver would end the report); a machine-readable format (nobody reads one yet, and the person sending it should be able to check it); sending it from the program (the person should read it first, and OxiTone only connects on a click, D155).
- **Reason:** what matters most is a card that does not work, so a refused engine, a panic, a crash and a report stopped by hand all have to leave something useful behind.
- **Consequence:** folders are removed by looking for paths, and names as whole words, so a driver that printed a serial number would have it included; none does so far. After a failed self-test, the error of each stem and the kernels chosen are printed for every attempt (D165), before the tuning is discarded.

## D167: a separate card is used before a built-in one, and a Vulkan tuning belongs to its card
- **Decision:** OxiTone chooses the card itself: the first separate one, then the first built in, then virtual ones. `CUBECL_WGPU_DEFAULT_DEVICE` names another, spelled as CubeCL does (`IntegratedGpu(0)`); a name that fits no card is an error and not ignored. The folder of a Vulkan tuning (D164) now contains the card's PCI numbers, such as `vulkan-10de-2208-htdemucs_6s-220500`.
- **Alternatives:** leaving the choice to CubeCL (the same order today, but nothing to test or to show before an engine is loaded); a setting in the app (one more control for the few who have two cards, and no such machine to try it on).
- **Reason:** CubeCL calls whatever it chose "default", so after a change of card the new one took over the tuning of the old, and the number of attempts as well.
- **Consequence:** Vulkan tunes itself once more per model and window. CUDA's tuning is not told apart by card, because CUDA has no such choice in OxiTone; the self-test still covers it. The order was tested with made-up lists, not on a machine with two cards.

## D168: Mesa's software driver is for `stems-bench` only
- **Decision:** `--software` runs the Vulkan engine on lavapipe. The app goes on refusing it.
- **Alternatives:** no such check, since it says nothing about AMD's or Intel's compilers; a CI job (the weights must not be stored, D155, and a run takes minutes).
- **Reason:** it is the only second driver available to the project. It works: see `docs/performance.md`, "Report for other graphics cards (M20)".

## D169: samples that are not finite or beyond +60 dBFS become silence at the chain's input
- **Decision:** the filter's input copy replaces every sample that is NaN, infinite or outside ±1000 by 0, before any plugin sees it.
- **Alternatives:** a reset in each plugin whose state went bad (the equalizers cannot tell cheaply, and each new plugin would need it); clamping (a stream of 1000s is still a blast); a check after the chain (the state is already spoilt).
- **Reason:** one NaN from any application silenced both equalizers until the chain was rebuilt, and 1e38 left the graphic EQ at +340 dB for seconds.
- **Consequence:** ordinary audio is bit-identical. It costs 0.1 µs per quantum on two channels.

## D170: an object that the server refuses is asked for five times, then not until the graph changes
- **Decision:** `Owned` counts refusals in a row. After `MAX_FAILURES` it waits for a change of the graph, which is an event of its own.
- **Alternatives:** a pause between tries (a timer); giving up for good (a server that recovers would need a restart of OxiTone).
- **Reason:** without a limit, a lasting refusal repeated as fast as the server answered: a million lines of log in five seconds.

## D171: *Calibrate* adds a tenth to the shortest hop
- **Decision:** the user chose it. A calibrated hop is the shortest that the slowest passes allow, plus 10 %, the same margin as in the warning and its offer.
- **Alternatives:** the warning alone waits for 10 % (a later warning); leaving it.
- **Reason:** a hop with nothing to spare was called too slow seconds after it had been set, though no hop was late.
- **Consequence:** somewhat more delay after calibrating. The measured hops and delays are in `docs/performance.md`.

## D172: when a chain is rebuilt, each channel group keeps its own auto gain
- **Decision:** the user chose it. `AutoGainProcessor` keeps loudness and gain for each channel position next to its meters, and a new chain starts every group from those of its channels. A position that the old chain did not have starts from the first group's.
- **Alternatives:** the first group's gain for all, as before.
- **Reason:** with separate groups, a change of rate, layout or order made the others jump.
- **Declined at the same time:** cancelling each channel's own device volume (D64). It would undo a balance that somebody set on the device.

## D173: equalizer settings are held to the ranges of the view
- **Decision:** `ParametricSettings` and `GraphicSettings` are limited when a profile is read, and an Equalizer APO import says which line was limited.
- **Alternatives:** wider limits for files than for the view (the view could then not show what is heard).
- **Reason:** `Gain 5000 dB` was imported without a word and silenced the output.
- **Consequence:** a profile edited by hand to more than ±24 dB sounds different. The app never wrote one, except from an import.

## D174: untested graphics cards are warned about, from a list in the code
- **Decision:** `cards.rs` holds `TESTED`, by the PCI numbers of maker and model. For any other card, the view shows a warning with the card's name and a button to the CPU engine, before the engine is loaded and as long as it is chosen. The card is looked up when the view of stem removal is first opened, on a thread of its own. CUDA's cards are read from `/sys` and `/proc`.
- **Alternatives:** blocking such cards (no reports would ever come in, D144); asking CUDA for its cards (loads it into every program start); a dialog (easily clicked away, and gone when it matters).
- **Reason:** the user wanted something clearly visible that does not block.
- **Consequence:** with several Nvidia cards, one untested card is enough for the warning, because OxiTone does not know which one CUDA takes.

## D175: standard controls carry the names, and one element gives focus to the rest
- **Decision:** what is not a standard control (tabs, plugin rows, knobs) contains a `Chooser`: a `FocusScope` with a visible ring, chosen with Space or Enter. Every control has an `accessible-label`. Focusing a knob selects its band, and the arrow keys turn it.
- **Alternatives:** standard tabs and lists of Slint (neither allows the drag to reorder nor a switch in each row).
- **Reason:** no plugin could be chosen without a mouse, and screen readers had no names to read.
- **Consequence:** in the band table's knobs, the arrow keys turn the knob; elsewhere in the view they nudge the selected band as before.

## D176: a value typed into the band table counts when the field is left
- **Decision:** leaving a field applies what was typed, as Enter does. An unchanged field applies nothing, so it adds no undo step.
- **Alternatives:** putting the old value back on leaving.
- **Reason:** the field went on showing 500 Hz while the band stayed at 110.

## D177: credits are checked, and the notices are made when a package is built
- **Decision:** `packaging/notices.py check` compares `docs/Credits.md` with the direct dependencies in the manifests, licence included, and runs in CI. `notices.py write` collects the licence files of everything linked in from Cargo's downloads, and each package carries the result as `NOTICES.rust`.
- **Alternatives:** `cargo-about` or `cargo-deny` (another tool to build in each of three containers, for what 150 lines do); a notices file in the repository (out of date with the next `cargo update`).
- **Reason:** the MIT, BSD and Apache licences of 463 libraries ask for their notices, and the packages had only two.
- **Consequence:** building a package needs Python 3.

## D178: a 7.8 s window and a 0.4 s hop by default on CUDA
- **Decision** (user, after listening): on CUDA both models start with the 7.8 s window and a hop of 0.4 s. Vulkan and the CPU keep D129's values. Changing the engine brings the new engine's window along, unless another than the old engine's default was chosen.
- **Alternatives:** 5 s everywhere, as D129 had it; 7.8 s on Vulkan too, where a pass takes about 340 ms and the hop would have to be 0.6 to 0.8 s.
- **Reason:** in almost every comparison the user found 7.8 s more open and clear, and the guitars cleaner, though a little more voice stayed. The hop keeps the share of the card's time that 0.25 s had at 5 s.
- **Consequence:** the delay on CUDA grows from 603 to 853 ms in stereo and from about 1.9 to 2.9 s in 5.1, and the engine takes about 130 MiB more on the card. Saved profiles keep their values. One listener, one card.

## D179: one slow pass is not "too slow"
- **Decision** (user): the view calls a hop too slow only from the second slow pass on. Before 100 passes are in, the hop is judged by the second slowest instead of the slowest. The hop on offer follows the same rule.
- **Alternatives:** waiting for 100 passes, 40 s on CUDA, during which a really slow engine would not be reported; leaving it.
- **Reason:** in the listening tests the message came twice soon after a start, when a single slow pass was enough for it.
- **Consequence:** one late hop can be heard as the original for a moment without a message; the log still has it.

## D180: the recorder writes to a ring, and a worker per file encodes
- **Decision:** the audio thread copies each block into a ring of at least 4 s and writes to an `eventfd` four times per second of audio. A thread that lives as long as the file reads, encodes and writes. `Ring` and `Wake` moved from `oxitone-stems` to `oxitone-core`, because both crates use them. Audio that was overwritten before it was read becomes silence of the same length, and is reported.
- **Alternatives:** a queue (`rtrb`), which cannot change the last block for the fade of a new order; a second PipeWire stream that records the monitor (another node in the graph, and it could not sit between plugins); encoding on the audio thread (never).
- **Reason:** the disk can stall without the audio noticing, and nothing polls.

## D181: encoders are compiled in
- **Decision:** `flac-codec` (Rust), `mp3lame-encoder` (LAME) and `vorbis_rs` (libvorbis with aoTuV). WAV is written by hand, because `hound` ends at 4 GiB, which is three hours of floating point stereo, and RF64 takes a few lines.
- **Alternatives:** `libsndfile`, one library for all four, but it writes MP3 only from version 1.1 on, and the AppImage is built on AlmaLinux 9, which has an older one; libFLAC (needs CMake to build); GStreamer or FFmpeg (large, and codecs differ between systems).
- **Reason:** every package has every format, with no new system library or build tool.
- **Consequence:** LAME is under the LGPL, which the GPL of OxiTone covers. MP3 at rates it does not have goes through `rubato`: LAME's own conversion let a 30 kHz tone at 192 kHz through as one of 18 kHz at −17 dB.

## D182: the recorder is last, also in profiles with an order of their own
- **Decision:** `Registry::place_last` marks one plugin per pipeline that `Profile::chain_order` puts at the end if the profile does not name it. All others still follow their predecessor (D75).
- **Alternatives:** after its predecessor, the limiter, as before.
- **Reason:** in a profile with the limiter moved up, the recorder would have missed the plugins below it without a word.

## D183: recording is not a setting
- **Decision:** the profile holds format, quality and folder. *Record* and *Stop* act on the `Recorder` and are stored nowhere. The plugin is on by default and does nothing until then.
- **Alternatives:** recording while the plugin is on.
- **Reason:** a profile or a start of OxiTone would have begun to record unasked, and undo would have started and stopped recordings.
- **Consequence:** with the plugin on but idle, a block costs one atomic exchange.

## D184: a recording with the input listens through a node that is linked to both pipelines
- **Decision** (the option: user): while a recording includes the input, a node without outputs, `oxitone_recorder`, is linked to OxiTone Input's capture ports, or to the microphone while the input pipeline is off, and to the first output of the output's chain. It writes stereo into a second ring at the output's position in the recording, and the worker adds the two.
- **Alternatives:** a processor at the end of the input's chain (that chain only runs while an application records, and on the microphone's own clock, so the two would drift apart); a resampler of our own against the drift; two files (the user would have to line them up).
- **Reason:** the link to the chain puts both devices into one graph, where PipeWire resamples whichever does not drive it. The link to the source wakes the microphone as any application does.
- **Consequence:** during such a recording the output runs even if nothing plays. The input is mixed in as stereo, so another microphone does not split the file. The first moments, until the links exist, have no input.

## D185: a mix of output and input goes through the limiter
- **Decision:** the worker runs the project's limiter over the mix, with a ceiling of −1 dB and 2 ms of lookahead, which it takes back out. A recording of the output alone stays as it was.
- **Alternatives:** the plain sum (live, music at 0 dB lost 1.3 dB of the voice to clipping); both at half level (quiet, and less of the bits used).
- **Reason:** music is often mastered up to full scale, so any voice on top clips.

## D186: the visualizer reads a ring once per rendered frame
- **Decision:** a `Scope` per pipeline, next to its `Meters`. The filter copies what leaves the chain into a `Ring`, only while the visualizer of that pipeline can be seen. The UI reads the ring in a binding that depends on `animation-tick()`, as the meters do (D81), and there does the transform and the drawing.
- **Alternatives:** a plugin at the end of the chain (it would be listed, could be moved, and is not heard in a profile that bypasses it); a second PipeWire stream on the monitor, as EasyEffects has with its spectrum node (another node in the graph); a thread for the analysis (it would need waking, and a frame costs well under a millisecond).
- **Reason:** no thread, no timer and no lock on the audio thread, and nothing runs while nothing is shown.
- **Consequence:** each filter holds 65 536 frames, 512 KiB in stereo. While audio flows and the visualizer is shown, the window renders every frame on every page, as pages with meters did before. Hiding it brings the old cost back.

## D187: the look of the visualizer
- **Decision** (user, who combined two of four prototypes): segmented bars, and over them the waveform of the last 8 s in white, edge to edge at the top of the window. A button next to *Undo* shows and hides it, and a handle changes its height. It is on by default.
- **Alternatives:** an oscilloscope line of 25 ms instead of the history, where a clip only flashes; plain bars; grey bars under a waveform in colours; a place under the profile row.

## D188: the tallest bar has the colour of the signal's peak
- **Decision:** the ramp from green to red is shifted so that the level of the tallest bar gets the colour of the sample peak. The rest of the bars follow from their distance to it.
- **Alternatives:** colours by the bars' own level, as most spectrum displays have them; all bars in the one colour of the peak.
- **Reason:** the user asked for colours that tell how close the sound is to clipping. Music spreads its power over many bands, so in the prototype no band passed −18 dB while the signal clipped, and everything stayed green.

## D189: the picture follows the screen's clock
- **Decision:** the position shown moves by the time between two frames, never past the audio that has arrived, and jumps ahead if it falls more than 0.25 s behind.
- **Alternatives:** showing all that has arrived.
- **Reason:** audio arrives in blocks, 21 ms apart at 1024 frames and up to 170 ms at 8192, so the waveform would move in steps.
- **Consequence:** the picture may be up to one block late, which the device's own buffer makes up for in part.
