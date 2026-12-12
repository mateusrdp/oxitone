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

## D11: lock-free hand-over with a return ring
- **Decision:** control → audio state travels as `Box<T>` through an `rtrb` SPSC ring. Replaced state goes back through a second ring sized for every state that can be in flight, and the control side frees it the next time it sends or collects.
- **Alternatives:** `triple_buffer` (needs `Clone` state and keeps three copies); an `ArcSwap`-style pointer (the audio thread could drop the last reference); a mutex with `try_lock`.
- **Reason:** wait-free in both directions, and the audio thread never frees memory. The receiver only accepts new state when it can retire the old.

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
