---
name: oxitone-plugin
description: Adds a new audio plugin (effect, dynamics, analysis or utility) to OxiTone, from DSP to view, tests and docs. Use when asked to create, port or scaffold an OxiTone plugin.
---

# Writing an OxiTone plugin

A plugin has a DSP engine, a control side, a real-time side, a view, tests and documentation. The host, chain and persistence never change for it. If yours seems to need that, look again at the existing plugins first; if it still does, make the host change a separate commit with its own decision.

This skill says where things go and what goes wrong. The code is the reference for signatures: read it, don't write from memory. If the two disagree, follow the code and correct this file.

## 1. Read first

- `CLAUDE.md`: process, conventions, checks. It applies throughout and is not repeated here.
- `docs/architecture.md`, sections *Real-time data flow* and *Plugin model*.
- `crates/oxitone-core/src/plugin.rs`, `processor.rs`, `handover.rs`, and `plugins/mod.rs`.
- The plugin closest to the new one (step 3), in all its files: `git ls-files | grep <id>`.

## 2. Settle the design

Decide these from the request, the existing plugins and measurement. Ask only about what the user alone can decide and is costly to reverse, all in one round. A substitution for something the user named always needs their consent.

| Question | Default |
|---|---|
| Stable `id` (snake_case, saved in profiles, never changes) and display name | |
| Pipelines: output, input or both | where it makes sense, not both by habit |
| Place in the default order, and why | the limiter stays last among what changes the level |
| Settings: unit, range, default, step | few on show, the rest under *Advanced* |
| Per channel group, or one for the whole plugin | per group |
| Latency | none; otherwise constant for any quantum |
| Meters | at most `VALUES_PER_PLUGIN` slots |
| `bypassed_by_default` | `true`, so that existing profiles sound the same |
| Built-in profiles that switch it on | none |

Add a milestone to `docs/plan.md` with acceptance criteria that can be measured, in the form of the earlier ones.

## 3. Choose the pattern

| The plugin | Follow | What it shows |
|---|---|---|
| is a cascade of biquads | `graphic_eq.rs`, `parametric_eq.rs` | `BiquadPlugin`: hand-over, crossfade, bypass and response curve come for free |
| runs one stage per channel group, whose state must survive an edit | `noise_gate.rs`, `compressor.rs` | `Grouped`, and `take_over` with `inherit` |
| changes its delay with a setting | `limiter.rs` | the new engine warms up unheard, then crossfades |
| has state that is costly or learns | `noise_reduction.rs` | the state lives as long as the chain; only parameters are sent, with `swap_latest` |
| adds something to the dry signal | `bass_enhancer.rs` | scratch buffers, work in chunks |
| needs files, a GPU, a slow computation or heavy dependencies | crate `oxitone-recorder` | a crate of its own, with a worker behind `Ring` and `Wake` |
| wraps a C library | crate `oxitone-rnnoise-sys` | vendored, static, SIMD chosen at run time |

These files are in `crates/oxitone-core/src/plugins/`.

## 4. DSP engine: `crates/oxitone-dsp`

Skip this for a trivial calculation. Otherwise write a module with no I/O, no plugin types and its own tests.

- Reuse before writing: `biquad`, `bank`, `dynamics` (detector, curve, ballistics, delay, sliding maximum, fast log2/exp2), `loudness`, `noise`.
- Hot loops: `multiversion` for SIMD, chosen at run time. Never `target-cpu=native`. Work out coefficients on the control side.
- Do no work at all when bypassed or neutral, and leave those samples bit-identical.
- Hold filter state so that it cannot blow up or stall. A one-pole in `f32` on an absolute gain stops short of its target; smooth the distance to it instead (D89).
- Nonlinear stages alias. Limit the band or oversample, and measure it.
- A new dependency has to earn its place (maintained, licence compatible with GPL-3.0-or-later, no new system library). It goes into `docs/Credits.md`.

## 5. Plugin: `crates/oxitone-core/src/plugins/<id>.rs`

**Settings.** A serde struct with `#[serde(default)]`, `Default`, `MIN_`/`MAX_` constants and `clamped()`. `decode_settings` clamps, because profiles are edited by hand. Store user units (dB, ms, Hz) in `f64`.

**Version.** Start at `settings_version: 1`. Adding a field with a default needs no new version. An incompatible change does, with a migration: the shared `decode` helper has none.

**Control side** (may allocate).
- `apply` builds finished state and sends it through `handover`.
- `ChannelSettings::Bypassed` carries no grouping. Keep the last one, as `Grouped` does.
- `PluginControl::latency` is right as soon as `apply` returns, before the audio thread has run.
- A detector ignores LFE channels (`detected`, `listening`).
- If a threshold refers to the level of the material, implement `set_source_volume`.

**Real-time side.** `process` never allocates, frees, locks, logs or makes a system call.
- Take new state only through `StateReceiver`, whose helpers check `can_retire`, so that nothing is freed here.
- `swap_latest` keeps the state boxed, so send a named struct: Clippy rejects a `Box<Vec<_>>` field. `take_over` works on the plain value.
- Allocate scratch in `prepare`. Any block length must work, one longer than `max_frames` included: switch at once instead of fading, never panic.
- A new chain starts in its final state, without a fade. Every later change, bypass included, is free of clicks and level dips.
- `Processor::latency` is 0 while bypassed and agrees with the control side.
- Publish meters once per block with `MeterWriter::set`.

## 6. Register: `crates/oxitone-core/src/plugins/mod.rs`

1. `mod <id>;` and `pub use` for the plugin, its settings, constants and `METER_*` slots. All plugins share this namespace, so a general name needs the plugin's in it (`MAX_LIMITER_RELEASE_MS`).
2. `registry.register(…)` after the existing ones in `register_builtin`.
3. `registry.place(…)` for each pipeline at the position from step 2, with a comment that says why it is there.
4. `set_default_settings` if the input needs other starting values.

A plugin in a crate of its own is registered in `crates/oxitone-app/src/main.rs` instead, with `place_first` or `place_last` if it needs an end of the chain.

A profile with an order of its own that does not name the plugin gets it right after its default predecessor (D75). Check that this is acceptable. Built-in profiles (`presets.rs`) are written once, so a change there reaches new installations only.

## 7. View: `crates/oxitone-app`

| File | Change |
|---|---|
| `ui/plugins/<id>.slint` | global `<Name>Ui` and `component View` |
| `ui/plugins/globals.slint` | export the global |
| `ui/plugins/views.slint` | import, and one `if plugin-id == "<id>"` line |
| `src/ui/plugins/<id>.rs` | `<Name>View` implementing `PluginUi` |
| `src/ui/plugins/mod.rs` | `mod`, one line in `all`, and `ranged!` if it uses `Editor::slider` |

- Build it from `ParamRow`, `Choice`, `MeterStrip`, `TransferView` and `Info`. A control of your own needs an `accessible-label` and keyboard focus through `Chooser`.
- Bind values two-way (`<=>`) to `in-out` properties. A drag replaces a one-way binding, and later pushes from Rust would not show.
- Ranges and lists come from the Rust constants, set in `bind`. Don't repeat the numbers in Slint.
- Sliders use `Editor::slider` or `adjust`, and `released` calls `checkpoint`, so that a drag is one undo step. Switches and choices use `edit`. A setting shared by all groups uses `edit_every_group`.
- `advanced` lives in the global, because the view is built anew each time it is selected.
- Meters read `Live` only through the existing components, which rest while nothing plays. Never add a `Timer`.

## 8. Tests

Take the closest plugin's test files as the model.

| File | Shows |
|---|---|
| `oxitone-dsp/tests/<engine>.rs` | the engine against theory or a reference, at 44.1, 48 and 96 kHz |
| `oxitone-core/tests/<id>.rs` | defaults, clamping and JSON round trip; bypass bit-identical; edits, regrouping and bypass without a click; groups and LFE; latency; meters |
| `oxitone-core/tests/<id>_no_alloc.rs` | no allocation or free through edits, regrouping, bypass and waking. One test per file, because of the global allocator |
| `oxitone-core/tests/<id>_timing.rs` | time per quantum, 2 and 8 channels, on and bypassed; release builds only |
| `oxitone-core/tests/profiles.rs`, unit tests in `plugin.rs` | which pipelines run it and where. The existing order lists need the new id |

- Click test: the largest step between samples against the slope of the sine, across the block boundary, with the switch near a peak. At a zero crossing a hard switch looks clean.
- That misses level dips. Also compare the peak of each 10 ms.
- With latency, send an impulse and compare its delay with the reported frames.
- `chain.rs` already runs every built-in plugin on broken samples (NaN, infinity, 1e38).
- See each new test fail once, by breaking what it guards.

## 9. Documentation

- `docs/manual/<page>.md` in the form of its neighbours: what it does, controls, channels, latency and load. Link it from `docs/manual.md` and from both lists in `docs/manual/plugins.md`.
- `README.md` plugin table. If it matters to people choosing the app, also `data/*.metainfo.xml` and the package description in `crates/oxitone-app/Cargo.toml`.
- `docs/architecture.md`: one entry under *Plugin model*.
- `docs/decisions.md`: the next free `D` numbers.
- `docs/performance.md`: the measured times, with command and machine.
- `docs/plan.md`: status row, and *Met by* with what was measured. List what was not tested.

## 10. Verify

Quick loop:

```sh
cargo test -p oxitone-dsp -p oxitone-core
cargo test --release -p oxitone-core --test <id>_timing -- --nocapture
cargo clippy -p oxitone-app --all-targets -- -D warnings
```

Then every check under *Before pushing* in `CLAUDE.md`.

Run the app if PipeWire and a display (or Xvfb) are available: the view shows and follows profile, group and tab changes; undo takes back one drag; the audio changes as expected; `pw-dump` shows the latency; nothing renders while the audio is stopped or the view is hidden. What could not be run is reported as untested, never as done.

## Done when

- [ ] The acceptance criteria are met by a test or a measurement, or listed as open.
- [ ] Existing profiles sound the same as before.
- [ ] Bypassed, it costs next to nothing and the audio is bit-identical.
- [ ] No allocation, lock or system call on the audio thread; no timer or polling anywhere.
- [ ] All checks pass and the documents of step 9 are current.
- [ ] Small commits on `feature/<topic>` and a pull request into `develop`, as `CLAUDE.md` says.
