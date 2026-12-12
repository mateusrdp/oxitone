# Decisions

Each entry records the decision, the alternatives considered and the reason.

## D1: native Rust biquads, not LSP LV2 equalizers
- **Decision:** write the equalizer DSP natively in Rust (`oxitone-dsp`).
- **Alternatives:** host the LSP equalizer LV2 plugins that EasyEffects uses.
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
- **Reason:** one node per pipeline with N in/out ports matches EasyEffects' proven graph, and keeps all unsafe FFI in one module.

## D13: graph changes coalesced by core sync, then reconciled idempotently
- **Decision:** callbacks record changes and request a `core.sync`. The reply triggers a single reconciliation that diffs the desired graph against the objects OxiTone owns.
- **Alternatives:** reacting to each event imperatively; a debounce timer.
- **Reason:** no timers, a consistent snapshot, and every situation (startup, hotplug, default change, layout change) takes one code path.

## D14: OxiTone's sink becomes the configured default; the target follows real-device defaults
- **Decision:** set `default.configured.audio.sink` to `oxitone_output`. When `default.audio.sink` names a real device (because the user picked one in system settings), make it the target and take the default back. On quit, hand the configured default to the target device.
- **Alternatives:** move each stream with `target.object` metadata; never touch the default.
- **Reason:** apps reach the virtual sink without per-stream bookkeeping, and "follow system default" keeps working because the user's selection is reinterpreted as the output device. Device choice inside the app (M4) will set the target explicitly instead.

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

## D21: releases and the apt repository
- **Decision:** a manually started `Release` workflow, on `main` only. The version comes from the git tags (`packaging/next-version.sh`: patch, minor, major or a custom version). The workflow then:
  1. builds the `.deb` with cargo-deb in a `debian:sid` container;
  2. creates the tag and a GitHub release with the package;
  3. rebuilds a signed apt repository from every final release (`packaging/build-apt-repo.sh`) and deploys it to GitHub Pages.
- **Alternatives:** committing version bumps to `main`, which needs write access to a branch nobody may push to; a `gh-pages` branch holding the pool, which is extra state; an unsigned repository with `[trusted=yes]`.
- **Reason:** `main` stays untouched by automation. The releases are the only state, so the site can always be rebuilt from them. apt verifies the repository's signature through `Signed-By`, which was tested locally, including rejection with the wrong key. Pre-releases go to the releases page but not to the apt repository. The version is stamped into `Cargo.toml` only inside the build, so `Cargo.toml` on the branches keeps a placeholder version.
- **Open:** the package does not yet include the desktop entry and icon. A launcher entry for a program without a window would start an invisible process, so they are added together with the UI (M4/M5). Packages are amd64 only.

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

## D26: built-in profiles are seeded once as ordinary files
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

## D31: SIGUSR1 reloads the active profile until the UI exists
- **Decision:** the headless binary re-reads `state.json` and the active output profile on SIGUSR1. SIGHUP still quits.
- **Alternatives:** repurpose SIGHUP (the daemon convention); a command-line client.
- **Reason:** it makes profile switching on a running pipeline usable and testable before M4, with no extra code paths. SIGHUP is what a closing terminal sends, so it must keep removing OxiTone's nodes. The UI will replace this.

## D32: configuration directory resolved by the app
- **Decision:** `oxitone-app` resolves `$XDG_CONFIG_HOME/oxitone` (default `~/.config/oxitone`) with the `directories` crate. `oxitone-core` takes the root as a path.
- **Reason:** core stays free of environment lookups and fully testable with temporary directories.
