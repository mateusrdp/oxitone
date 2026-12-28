# OxiTone plan

Sizes: **S** ≈ 1 day, **M** ≈ 2–4 days, **L** ≈ 1–2 weeks of focused work.

## Status

| Milestone | State |
|---|---|
| M1 | done |
| M2 | done (hardware listening test of the crossfade and automatic rate switching still open) |
| M3 | done (verified with null sinks; hardware listening test still open) |
| M4 | done (verified under Xvfb with null sinks; checking on a real desktop, with the file dialogs and HiDPI, still open) |
| M5 | done (verified under Xvfb with a test StatusNotifierWatcher; minimising stays a normal minimise (D46), and checking on KDE and GNOME is still open) |
| M6 | done (verified under Xvfb with null sinks and remapped test sources; a real microphone is still to be tried) |
| M7 | done (packages verified in containers and CI; the live audio and tray test ran on Debian sid only, because Fedora and AlmaLinux images could not be pulled into the session) |
| M8 | done (verified with unit tests and under Xvfb with a null sink; checking the drag on a real desktop and with a touchpad still open) |
| M9 | done: foundations for non-EQ plugins |
| M10 | done: bass enhancer (PR into develop) |
| M11 | done: noise gate (PR into develop, stacked on PR #35) |
| M12 | done: limiter (PR into develop, stacked on PR #36) |
| M13 | done: auto gain (PR into develop, stacked on PR #37) |
| M14 | done: compressor (PR into develop, stacked on PR #38) |
| M15 | done: noise reduction (PR into develop, stacked on PR #39) |
| M16 | mic auto gain and compressor (PR into develop, stacked on PR #40) |
| M17 | done: stem removal is feasible, go (decisions D126 to D132) |
| M18 | done: the streaming engine works (decisions D133 to D143) |
| M19 | done (measured live on one Nvidia card with null sinks; listened to on a real sound card; AMD and Intel cards are open) |
| M20 | done, as far as it needs no AMD or Intel card (decisions D166 to D168); the rest is for someone who has one, see `docs/gpu-support.md` |
| M21 | done (measured live on one Nvidia card with null sinks; listened to on a real sound card) |
| M22 | done: a change of the graph's rate is noticed at once (measured live with null sinks under PipeWire 1.6.12) |
| M23 | done: full code review (`docs/review.md`), a warning on untested graphics cards, credits, and the README and documentation brought up to date (decisions D169 to D177) |
| M24 | done: a recorder for the output (measured live with null sinks; the folder dialog, a real sound card and real surround are open; decisions D180 to D185) |
| [#72](https://github.com/mateusrdp/oxitone/issues/72) | done: visualizer (measured live with a null sink; a real screen, a graphics card and a scaled display are open; decisions D186 to D189) |

No milestone is open. What was heard in the listening tests, and what stays untested, is at the end of this page.

## M1: workspace and DSP core (M)
Cargo workspace, toolchain pin, CI, and `oxitone-dsp`.

Acceptance criteria
- `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings` and `cargo test` pass in CI (`debian:sid` container, rustup stable).
- RBJ biquad designs for bell, low/high shelf, low/high pass, notch, band pass and all pass match closed-form reference magnitudes to within 1e-9 dB at the defining points (centre gain, shelf mid-point, −3 dB corner).
- The multichannel cascade processes any channel count, with SIMD across channels and runtime CPU-feature dispatch. It never allocates in `process` (checked by a counting allocator test).
- The graphic EQ's corrected response matches slider positions to within 0.5 dB at every ISO centre for random settings in ±12 dB.
- Parameter changes crossfade without discontinuities (test: maximum sample-to-sample step during a gain jump stays bounded).
- Criterion benchmarks and a per-quantum timing test for 2/6/8/32 channels × (32 graphic + 32 parametric) bands, with results recorded in `docs/performance.md`.

## M2: PipeWire output passthrough (M)
`oxitone-core` (processor trait, lock-free state hand-over) and `oxitone-pw`.

Acceptance criteria
- On start, "OxiTone Output" (a `support.null-audio-sink` adapter) appears with the default device's channel count and positions.
- One `pw_filter` node with N input and N output DSP ports runs the (flat) DSP chain in an RT-process callback.
- Links: sink monitor → filter → target device, matched by `audio.channel`. OxiTone's own nodes are never chosen as targets.
- When the default device changes, links follow; when its layout changes, ports are reconfigured and the virtual sink is recreated only if positions differ.
- On quit, every node and link is removed and the previous default sink is restored.
- Verified with `pw-dump`, `pw-link -l` and playback; multichannel verified with a null sink using `audio.position=[FL FR FC LFE RL RR SL SR]`.

## M3: both EQ plugins in the chain, with profiles (L)
- `Plugin` trait and registry, chain (Graphic → Parametric), per-plugin bypass.
- Channel groups (linked / front, centre, LFE, surrounds, rears / individual), each owning its own settings.
- Profiles: versioned JSON per pipeline, per-plugin sections keyed by stable id, atomic writes, event-driven debounced save, built-ins (Flat, Music, Movie, Game, Voice; both EQs, loudness-neutral, D63).
- Equalizer APO / AutoEQ import and export (edge cases cross-checked against EasyEffects `src/equalizer_apo.cpp`).

Acceptance: profile round-trip tests; unknown plugin sections are kept; migration hook exercised by a v0 fixture; APO import fixtures parsed correctly; switching profiles in a running pipeline is click-free.

Met by:
- `oxitone-core/tests/profiles.rs`: round trips through JSON and disk; `profile_future.json` (unknown and newer sections kept); `profile_v0.json` (migration); store CRUD, state and the saver.
- `oxitone-core/tests/apo.rs`: an AutoEQ file and an edge-case fixture with CRLF and a BOM, plus an export round trip.
- `oxitone-core/tests/chain.rs`: the largest sample step while switching profiles or bypassing stays within the sine's own slope, and the test fails with the crossfade disabled.
- Live checks with null sinks. In stereo, switching to a +12 dB profile mid-stream measured +12.0 dB, with the largest step at the switch at 0.0519 against a slope bound of 0.0521. In 7.1, per-role groups were measured exactly on the right channels.

## M4: Slint UI with curves (L)
- Main window: pipeline tabs, plugin list with bypass toggles, group selector.
- Graphic EQ sliders and preamp; parametric band table.
- Response curves rendered with tiny-skia into a `SharedPixelBuffer` (compare against a Slint `Path` by measurement), redrawn only on parameter change or resize. Combined chain curve.
- Editable parametric curve: drag (frequency/gain), wheel (Q), double-click (add), context menu (type/delete), keyboard nudging.

Acceptance: no frames rendered while hidden or idle (checked with a render counter); curve redraw measured under 1 ms at 1080p width.

Met by:
- Frame log (`RUST_LOG=oxitone::render=debug`): 0 frames during 5 s idle, and 0 while the window was unmapped and device events arrived (`docs/performance.md`).
- `curve_redraw`: 0.74 ms after a parametric edit and 0.84 ms after a graphic edit at 1920 × 400 px. tiny-skia beat a Slint `Path` from the edit to finished pixels, 1.50 ms against 2.41 ms (D39).
- End to end under Xvfb against null sinks:
  - Profile switching, creation and grouping by role on a 7.1 sink, with only the edited group saved.
  - Adding bands by double-click, dragging, Q by wheel, keyboard nudging, and type changes through the context menu.
  - Device selection, without OxiTone's own nodes on offer.
  - Window geometry restored on the next start.
- Live audio: a +12 dB band at 1 kHz set from the curve measured +12.00 dB. Bypass gave 0 dB, the pipeline switch off gave 0 dB (audio straight to the device), and back on gave +12 dB, with the stream playing throughout.
- SIGTERM removes every node and hands the default back.

## M5: tray, single instance, hidden start, autostart (M)
- Slint `SystemTrayIcon` (fall back to `ksni` only if it proves insufficient on KDE or GNOME): show/hide, per-pipeline toggle, per-pipeline profile submenu, quit; left click toggles the window.
- Closing or minimising hides the window completely; processing continues.
- Single instance through D-Bus activation (`zbus`); `--hidden`; XDG autostart toggle. Later, a "Start minimised to tray" setting (D68).

Acceptance: a second launch raises the existing window and exits; with the window hidden, the process uses no CPU apart from audio processing.

Met by (under Xvfb with PipeWire 1.0.5, null sinks and a minimal StatusNotifierWatcher on the session bus):
- **Tray:**
  - The item registered even when the watcher started after OxiTone.
  - `Activate` toggled the window.
  - Through `com.canonical.dbusmenu`: picking the +12 dB profile measured +12.00 dB; Output off gave 0 dB (no OxiTone node, default handed back); on gave +12 dB again.
  - Creating, renaming and deleting a profile and flipping the switch in the window showed in the menu at once, and the other way round.
- **Hiding:** closing hides the window with no taskbar entry (checked with `wmctrl -l` under openbox) while audio keeps playing. 0 frames were rendered while hidden, also as sinks came and went. The geometry is saved when the window hides.
- **Quit:** tray Quit, the settings popup's Quit and SIGTERM all saved the pending changes, removed every node and handed the default back.
- **Single instance:** a second launch showed the window and exited in 9 ms. With `--hidden` it exited without showing it. `--hidden` as the first launch started with only the tray icon, or showed the window when there was no tray.
- **Autostart:** the switch wrote, removed and rewrote the entry, `desktop-file-validate` accepted it, and the switch showed its real state after a restart and after the file was removed by hand.
- **CPU while hidden:** see `docs/performance.md`.
- **Not done as asked:** minimising keeps its taskbar entry (D46).

## M6: input pipeline (M)
Capture device → chain → "OxiTone Input" virtual source, with its own device selector, chain, profile and on/off toggle.

Acceptance: recording from "OxiTone Input" captures processed audio; feedback loops are impossible by construction.

Met by (under Xvfb with PipeWire 1.0.5 and WirePlumber 0.4.17; the capture device was a null sink "mic" whose monitor `module-remap-source` exposes as the source "TestMic", carrying a 1 kHz tone at −23.01 dBFS; output went to a null sink "Speakers"):
- **Processed capture:** recording OxiTone Input with `pw-record` (`node.dont-reconnect=true`) measured −11.01 dBFS with a +12 dB band in the input profile, so +12.00 dB. Bypassing the parametric EQ gave 0.00 dB, the Flat profile 0.00 dB, and turning the input off removed `oxitone_input` and `oxitone_input_chain` and gave the default source back to TestMic. Throughout, the output measured its own +6 dB profile (+6.00 dB) at the same time.
- **Layouts:** mono (`module-remap-source channels=1`) and stereo capture both measured +12.00 dB. Switching the default source between them recreated the virtual source with the new layout, and an app recording from the default source followed it each time.
- **Sample rate:** with `clock.force-rate` 96000 and back, each chain was rebuilt for the new rate and both still measured +12 / +6 dB.
- **No feedback** (D53): the unit test `devices_exclude_own_nodes_and_monitors`, and live with `pw-link -l` after each step: setting the default source to `oxitone_output.monitor`, `speakers.monitor` and `mic.monitor`, writing `oxitone_output` and `oxitone_input` straight into the default metadata, and pinning OxiTone's nodes, a sink as input and a source as output in `state.json`. The input chain was only ever fed by TestMic or MonoMic, the output chain only fed Speakers, and the selectors listed only TestMic (input) and the two real sinks (output).
- **UI:** the Input tab shows its own device, profile, plugins, groups and curve; each tab kept its selected plugin (since D123, changing the tab selects the first plugin that is on). Profiles created and deleted on the Input tab showed in the tray at once, and a tray pick for Input left the Output tab untouched.
- **Tray** over `com.canonical.dbusmenu`: the Input check item turned the pipeline off and on (0 dB, then +12 dB), and the "Input profile" items switched profiles with the right check marks.
- **Quit** from the tray, and SIGTERM, removed all four nodes and handed both defaults back; with the input off, quitting left the user's default source alone.
- **Idle:** see `docs/performance.md`.

## M7: polish and packaging (L)
Three package formats from one Release workflow, two signed repositories on one GitHub Pages site, and the documents brought up to date for the finished app.

- **Debian package** (cargo-deb): every library the binary opens at run time is in `Depends` (found with `LD_DEBUG=libs` under Xvfb), an AppStream metainfo file with screenshots, and hicolor icons next to the scalable one.
- **RPM package** for current Fedora, with the same files and `Requires` for PipeWire, WirePlumber and the runtime libraries.
- **dnf repository** under `/rpm` on the Pages site, next to the apt repository: signed packages, `createrepo_c` metadata with a detached signature on `repomd.xml`, the public key and an `oxitone.repo` file with `gpgcheck=1` and `repo_gpgcheck=1`. Like the apt repository, it is rebuilt from every final release on each release, and both repositories are signed with one key.
- **AppImage** (x86_64) built on an old base for broad glibc compatibility, bundling nothing that must match the system (PipeWire, GL, X11/Wayland, the AppImage exclude list), with GitHub update information and a `.zsync` file. "Start at login" writes the AppImage's path, not the temporary mount.
- **Release workflow** builds all three formats and attaches them to the release; final releases also deploy the site with both repositories. CI builds and install-tests the packages on PRs that touch packaging.
- **Docs:** README with apt, dnf and AppImage instructions, screenshots of both tabs in light and dark, and build dependencies for Debian and Fedora; `docs/releasing.md` with the one-time setup; a final pass over architecture and decisions.

Acceptance criteria
- `apt install ./oxitone_*.deb` succeeds on a clean `debian:sid`, and the desktop entry, icons (scalable and hicolor PNGs) and metainfo land where launchers and software centres look. `appstreamcli validate` and `desktop-file-validate` pass.
- On a clean `fedora:latest`, adding `oxitone.repo` and running `dnf install oxitone` from a locally served copy of the site succeeds with package and repository signature checks on, and fails with a wrong key. The same holds for apt on `debian:sid`.
- The AppImage starts, processes audio (+12 dB measured on a +12 dB profile) and shows its tray icon on Debian sid, Fedora and the oldest distribution claimed, under Xvfb with the test session. Its autostart entry runs the AppImage file.
- The Release workflow passes actionlint, and every packaging script runs in the container it runs in on GitHub.

Met by (the test session is the one from M6: Xvfb, PipeWire 1.0.5 and WirePlumber 0.4.17 on the Ubuntu 24.04 host, null sink "Speakers", a remapped source "TestMic" carrying a 1 kHz tone at −23.00 dBFS; apps in containers used it over the host's sockets, so each package's own libpipewire talked to that daemon):
- **`.deb` on `debian:sid`** (an image built from deb.debian.org with mmdebstrap): `apt install ./oxitone_0.7.0-1_amd64.deb` installed it with 284 packages, `check-installed.sh` found the binary, desktop entry, metainfo, the scalable and eight PNG icons and every run-time soname. The installed app measured +12.00 dB on output and input with +12 dB profiles and registered its tray icon. rofi listed "OxiTone (Equalizer)" with its icon. `desktop-file-validate` and `appstreamcli validate` pass (D56, D57).
- **apt repository on `debian:sid`:** with a wrong key `apt update` failed ("is not signed"); with the published key, `apt install oxitone` worked, over HTTP here and from `file://` in CI.
- **`.rpm` and dnf repository on `fedora:latest`** (in CI, because quay.io's image storage was blocked here): `dnf install ./oxitone-*.rpm` and the same checks passed; with a wrong key dnf refused the repository ("repomd.xml GPG signature verification error: Signing key not found"); with the published `.repo` file dnf imported the key, checked metadata and package, and installed. Here, `rpm --checksig` and Ubuntu's dnf 4 checked the Ed25519 signatures and refused a wrong key (D58, D59).
- **AppImage:** built in `almalinux:9` in CI and run on `debian:sid`, `fedora:latest` and `almalinux:9` there (`--version`, which loads the binary against each system's libpipewire, fontconfig and glibc). The binary built there needs glibc 2.34 (`objdump -T`), and the build fails if that ever rises. Live, an AppImage built here started on `debian:sid` with only PipeWire, fontconfig and the display libraries installed, measured +12.00 dB on output and input, registered its tray icon, and "Start at login" wrote `Exec=/opt/OxiTone-0.1.0-x86_64.AppImage --hidden` (D60). Its update information and `.zsync` were checked with `objcopy` and the file's header.
- **Not verified:** the live audio and tray test on Fedora and AlmaLinux 9 (no images in the session), AppImageUpdate against a real release, and the Release workflow itself, which runs only on `main`; every script it runs ran in its container in the Packages workflow (D61, D62), and `actionlint` passes.

## M8: reorder plugins by dragging, and hide disabled plugins (S–M)
- The plugin order is part of the profile (optional `"order"`); without it the registry order applies (D75).
- Reordering a running chain is click-free and dip-free: the new chain warms up on the live input for 100 ms, then crossfades in over 10 ms (D76).
- The plugin list is reordered by dragging rows; the other rows slide aside while one is dragged, and a move is one undo step (D77).
- "Hide disabled" leaves bypassed plugins out of the list, apart from the selected one (D78).

Acceptance criteria
- Profiles round-trip with and without `order`, keep unknown ids, place a plugin the list does not name after its registry predecessor, and store no order once the plugins are back in registry order.
- Reordering mid-stream keeps the largest sample step within the sine's slope and the level within 1 %; the test detects a switch without crossfade and a crossfade without warm-up.
- No allocation on the audio thread while a reordered chain is adopted, run alongside the old one and retired.
- Live: the order changes the running chain without a level change, survives a restart, and undo restores it; "Hide disabled" is saved and keeps the selected plugin visible.

Met by:
- `oxitone-core/tests/profiles.rs`: `plugins_run_in_registry_order_until_moved`, `unlisted_plugins_follow_their_registry_neighbour_and_unknown_ids_are_kept`, and `hide_bypassed` in the state round trip.
- `oxitone-core/tests/chain.rs::reordering_while_running_is_click_free`: switched at the output's peak on a +24 dB boost at 100 Hz, the largest step stayed within 1.05 × the sine's slope and the lowest 10 ms peak at 0.998 of steady state. A hard switch to a fresh chain exceeded the step bound; without the warm-up the level fell to 0.70.
- `oxitone-core/tests/no_alloc.rs`: zero allocations over ten 1024-frame cycles of a 6-channel reorder, including retirement.
- Under Xvfb (PipeWire 1.0.5, WirePlumber 0.4.17, null sink "Speakers"): dragging Parametric EQ above Graphic EQ wrote `"order": ["parametric_eq", "graphic_eq"]`, the order came back after a restart, Ctrl+Z restored the previous order and Ctrl+Shift+Z the new one. Three reorders during a 1 kHz tone at −23 dBFS through a +12 dB profile kept every 10 ms window at −11.00 dBFS, with the largest step (0.0368) within the sine's slope bound (0.0387). With "Hide disabled" on, a bypassed Parametric EQ left the list, a bypassed but selected Graphic EQ stayed, and the setting was saved.

## M9: foundations for non-EQ plugins (M)
What the dynamics, bass and noise plugins that follow need from the host, with no new audible plugin.

- **Per-pipeline plugin sets.** Each pipeline has its own registry with its own plugins and default order (output and input may differ). Profiles keep sections and `order` entries for plugins their pipeline does not have.
- **Latency.** `Processor::latency()` in frames. The chain sums it; the filter's ProcessLatency follows, updated with `pw_filter_update_params` on the PipeWire thread whenever the sum changes, never on the audio thread.
- **Meters.** Processors publish a few `f32` values per quantum to atomics (one relaxed store each). The UI reads them in step with frames (`animation-tick()`) only while a page with a meter is visible, with no timer, and they rest when audio stops.
- **Dynamics core** in `oxitone-dsp`, shared by the gate, limiter and compressor: peak/RMS detector with an optional sidechain high-pass, attack/release ballistics, soft-knee gain computer in dB, sliding-window maximum, lookahead delay line (preallocated for the largest setting at 192 kHz), linked detection over a channel group of any size with the LFE left out, SIMD gain across channels, fast log2/exp2 within 0.01 dB of `std`. Parameter changes keep the envelope state.
- **UI host support** for plugins without a frequency response: a meter strip widget and a transfer-curve view (static curve with tiny-skia, redrawn only on edits, plus a live dot from a meter).

Acceptance criteria
- A test-only pass-through plugin with N frames of latency reports exactly N in `pw-dump`, and `jack_iodelay` shows the change. The sum covers several plugins, bypass, and a reorder crossfade (the new chain's value). The update never runs on the audio thread.
- Each pipeline builds its chain from its own set in its own default order; a profile keeps sections and order entries for plugins the pipeline lacks, and writes them back unchanged.
- Meters: the audio thread makes one relaxed store per value and no other call. The UI reads only while a meter is visible, on frame ticks with no timer. The render counter shows 0 frames while the window is hidden or another page is shown, and while audio is stopped.
- Dynamics core unit tests cover the static curve (hard and soft knee), attack and release time constants, the sliding maximum, linking (group of any size, LFE left out), and no allocation (counting allocator). The fast log2/exp2 stay within 0.01 dB of `std`.
- All existing tests pass; fmt, clippy `-D warnings` and CI are green.
- Per-quantum costs (best-of-N) are recorded in `docs/performance.md`.

Met by (M13; the test session of M12, with output profiles of auto gain into the limiter and a null sink as the device)
- Targets and convergence: `crates/oxitone-dsp/tests/auto_gain.rs`. Live, pink noise at −40, −23 and −10 LUFS came out at −23.01, −18.01 and −14.01 LUFS for the three targets (max boost 30), measured with `ebur128` on a capture of the sink's monitor; from −40 LUFS to −18 at 3 dB/s it was on target 10 s after the start.
- Rate and limits, silence, pauses, LFE, weights and groups: the same test file. Live, the level after 6 s of silence was the level before it (−18.01 LUFS).
- Changes: `crates/oxitone-core/tests/auto_gain.rs` (fails with the gain ramp removed). Live, switching bypass, target, max boost and channel mode during a sine left the largest sample step at the sine's slope.
- Volume: `a_volume_ahead_of_the_input_is_kept` and the core test of the controller. Live, with OxiTone Output at 100 %, 50 % (−18.06 dB) and back, a pink noise at −23 LUFS came out at −18.00, −36.06 and −18.00 LUFS.
- Allocation: `auto_gain_no_alloc.rs` in `oxitone-dsp` and `oxitone-core`.
- Placement: `crates/oxitone-core/tests/profiles.rs`. Live `ProcessLatency`: 96 frames, all of it the limiter's 2 ms lookahead; the core test checks that auto gain reports 0.
- Render counter and costs: `docs/performance.md`.

Met by:
- Per-pipeline sets (D79): `tests/profiles.rs::each_pipeline_orders_its_own_plugins_and_profiles_keep_the_rest`; each pipeline's chain and tab list use `Registry::default_order`.
- Latency (D80): `tests/latency.rs` (sum over several plugins, bypass, reorder crossfade). Live, null sink: `pw-dump` ProcessLatency `rate` 0, 480, 1024 for the test probe at those frames, and 259 after editing 256 → 259 in the running UI; `jack_iodelay` 1024, 1504 and 2048 frames. The update runs in `Pipeline::sync_latency` on the PipeWire thread.
- Meters (D81): one relaxed store per value. Render counter, release build, 5 s each: 310 frames visible and streaming, 0 with no audio, 0 on another page while streaming, 0 minimised, 0 after the audio stopped.
- Dynamics core (D82): `tests/dynamics.rs` (11 tests), `tests/dynamics_no_alloc.rs`, `fastmath` unit tests (under 0.001 dB; the criterion asks for 0.01 dB).
- Host UI: `MeterStrip`, `TransferView` and `src/ui/transfer.rs`, shown by the test-only probe view.
- Costs in `docs/performance.md`.

## M10: bass enhancer (S–M), output pipeline
The first audible plugin on the M9 foundations. It adds 2nd and 3rd harmonics of the bass, so small speakers and headphones that cannot reproduce the fundamental still suggest it.

- **Signal path** per channel: the input is split with a 4th-order Linkwitz-Riley low-pass at *Scope* (default 120 Hz) into a band. The band is driven into a memoryless polynomial (`p·u² + q·u³`, the even term making it slightly asymmetric), high-passed at *Floor* (default 30 Hz, 4th order) so nothing lands below what the speaker can play, scaled by *Amount* and added to the dry signal. The band is limited to about 250 Hz and the polynomial has order 3, so the harmonics stay far below Nyquist and no oversampling is needed.
- **Level compensation** (as D63 does for the EQs): the plugin scales its output so that switching it on leaves the K-weighted loudness of pink noise at a reference level unchanged. It is measured on the control side by running the real processor over a deterministic noise buffer.
- **Meters:** the level of the band entering the shaper and the level of the harmonics added, in dB.
- **UI:** *Amount* as the one main control. Under *Advanced*: Scope, Floor, Harmonics (2nd to 3rd balance) and Drive. A band view shades the processed range, and a meter strip shows the band and the harmonics. The view is a Slint component with no timer; its meters follow D81.
- **Pipeline:** output only, last in the default order after the EQs. Bypassed by default, so existing profiles sound the same. Zero latency. Sections kept by the input pipeline's profiles, as for any plugin it does not run (D79).
- **Detector:** the shaper is static, so no level detector is needed in the signal path. The dynamics core is used where a detector is required (M11 onward). Recorded in D83.

Acceptance criteria
- For a sine at 60 Hz, the 2nd and 3rd harmonic levels match the closed-form design (crossover gain included) within 0.5 dB at several input levels and balance settings. Fourier components are taken with a single-bin DFT over whole periods.
- Everything above 12 kHz stays below −100 dBFS while the driven band stays inside the exact range (up to the knee, see D84), at 44.1, 48 and 96 kHz. For full-scale bass driven into the limit it stays below −80 dBFS at 40 and 120 Hz and below −65 dBFS at 250 Hz (the first plan's −90 dBFS could not hold, D84).
- After compensation the K-weighted loudness change on pink noise at default settings is within ±0.5 LU at the reference level and at ±6 dB around it (measured under 0.02 LU); at the reference level it is within 0.2 LU for any setting (D85).
- Bypassed, the output is bit-identical to the input and costs nothing. Switching on and off, and moving any control, keeps the largest sample step within the dry sine's slope.
- No allocation on the audio thread over a run that changes every setting and toggles bypass (counting allocator).
- The plugin is in the output pipeline's set and not in the input's; an input profile that carries its section keeps it and writes it back unchanged.
- The reported latency stays 0 (`pw-dump`).
- Meters are one relaxed store per value. The render counter shows 0 frames while the view is hidden, on another page, minimised, or while audio is stopped, and frames only while the view is visible and audio flows.
- All existing tests pass; fmt, clippy `-D warnings` and CI are green. Per-quantum costs (best-of-N, 2 and 8 channels, bypassed and active) are recorded in `docs/performance.md`.

Met by (M10)
- Harmonics: `tests/bass_enhancer.rs`; live, 60 Hz at −30 dBFS, Amount 100 %, Drive +6 dB: 2nd harmonic −58.3 dBFS (closed form −57 dBFS after the filters), 3rd −97.8 dBFS; Amount 50 %: −64.3 dBFS. The fundamental stayed at −30.0 dBFS.
- High frequencies: inside the exact range below −100 dBFS (about −150 dBFS measured); overdriven −85 to −70 dBFS (D84).
- Loudness: 0.03 dB change of RMS live; ±0.02 LU at ±6 dB for the default, ±0.35 to 0.41 LU for the strongest settings (D85).
- Bypass bit-exact, no clicks, no allocation: `tests/bass_enhancer.rs`, `tests/bass_no_alloc.rs`.
- Pipeline: `tests/profiles.rs`. Latency: `pw-dump` shows ProcessLatency 0 on `oxitone_output_chain`.
- Render counter (release, Xvfb, llvmpipe), 5 s each: 309 frames with the page visible and streaming, 0 with no audio, 0 on the Graphic EQ page, 0 minimised, 0 after the audio stopped.
- Cost per quantum of 1024 frames: 20.1 µs (2 channels) and 53.2 µs (8 channels) active, under 0.1 µs bypassed (`docs/performance.md`).

## M11: noise gate (S), input pipeline
The first plugin whose decision has memory, and the first on the dynamics core's detector and ballistics for something other than a curve. It keeps room noise out of calls: the signal is attenuated by *Range* (default −40 dB, not a mute) while nobody speaks.

- **Signal path** per channel group: the detector takes the largest magnitude over the group's channels (the LFE left out), through a 2nd-order high-pass in the sidechain (default 80 Hz) that shapes only what the detector sees. A state machine compares it with two thresholds. The gate opens when the level reaches *Threshold*. It stays open while the level is at or above *Threshold − Hysteresis*, and it closes *Hold* after the last sample that was. The gain moves towards 0 dB (open) or *Range* (closed) with *Attack* when rising and *Release* when falling, as one-pole smoothing in dB, like the rest of the core (D82). The same gain reaches every channel of the group.
- **Levels** are peak levels in dBFS: a sine of amplitude *A* reads 20·log10 *A*, after the sidechain filter. The meter shows the same quantity, so the threshold marker and the bar agree.
- **Latency:** none. There is no lookahead, so the first milliseconds of a word pass at the attenuation the gate has while it opens (Attack sets how many).
- **Meters:** the input level seen by the detector (peak over the quantum, dB) and the gain applied (dB, zero or below).
- **UI:** a threshold slider drawn over a live input-level meter, with the close threshold shown beside it, so the user sees where voice and room noise sit. Under *Advanced*: Hysteresis, Hold, Release, Range (and Attack and Sidechain high-pass). The view is a Slint component with no timer; its meters follow D81.
- **Pipeline:** input only, first in the default order, in front of the EQs (noise reduction will go in front of it, M15). Bypassed by default, so existing profiles sound the same. Bypassed, it does no work and the output is bit-identical to the input. Sections kept by the output pipeline's profiles, as for any plugin it does not run (D79).
- **Dynamics core:** whether the gate needs a state machine or fits `Curve` and `Ballistics` is decided in D87.

Acceptance criteria
- Thresholds: for a 1 kHz sine, the gate opens at the threshold and stays shut below it, within 0.5 dB, at several thresholds. It closes at threshold − hysteresis within 0.5 dB, and between the two thresholds it keeps whichever state it had (checked in both directions).
- Times: the delay from the last sample at or above the close threshold to the start of the fall is the hold time within 5 % (50, 100 and 500 ms); the release and attack time constants (63.2 % of the change) are within 5 %, at 44.1, 48 and 96 kHz.
- Range: a closed gate attenuates by Range within 0.1 dB; the default is −40 dB and a range of 0 dB passes the signal unchanged.
- Sidechain: a tone under the high-pass corner that is 6 dB over the threshold does not open the gate; the same tone opens it with the sidechain at its lowest corner.
- Linking: a group opens as one when only one channel is loud; the LFE does not open it; with individual groups each channel gates on its own.
- No chatter: on a clip of word-like bursts with a noise floor (amplitude-modulated, with dips inside each word), the gate changes state once per word, never twice within the hold time, offline and live on `oxitone_input`.
- Bypassed, the output is bit-identical to the input and costs nothing. Switching bypass or moving any control keeps the largest sample step within the dry sine's slope. Regrouping keeps the gain the channels had.
- No allocation on the audio thread over a run that changes every setting, regroups and toggles bypass (counting allocator).
- The plugin is in the input pipeline's set and not in the output's; an output profile that carries its section keeps it and writes it back unchanged. The reported latency stays 0 (`pw-dump`).
- Meters are one relaxed store per value. The render counter shows 0 frames while the view is hidden, on another page, minimised, or while audio is stopped, and frames only while the view is visible and audio flows.
- All existing tests pass; fmt, clippy `-D warnings` and CI are green. Per-quantum costs (best-of-N, 2 and 8 channels, open, closed, transitioning and bypassed) are recorded in `docs/performance.md`.

Met by (M11; the test session is the one from M10, with the gate on `oxitone_input` fed by a null sink "mic" through the source "TestMic")
- Thresholds: `tests/gate.rs` (open, close, between the thresholds, both directions). Live, a 0.5 dB staircase at threshold −40 dB, hysteresis 6 dB: first open at −40.0 dB going up, first close at −46.0 dB going down.
- Times: `tests/gate.rs` at 44.1, 48, 96 kHz and hold 50, 100, 500 ms, within 5 %. Live (hold 100, release 150, attack 30 ms, four bursts): hold 100.0 ms, release 150.1 ms, attack 30.3 ms.
- Range: −39.99 dB closed live (default −40 dB); range 0 passes unchanged (`tests/gate.rs`).
- Sidechain and linking: `tests/gate.rs` (`the_sidechain_keeps_rumble_from_opening_the_gate`, `the_group_opens_as_one_and_the_lfe_does_not_open_it`, `separate_gates_work_on_their_own_channels`).
- No chatter: offline, 1 + 2 per word transitions and none within the hold time; the negative control chatters. Live, the words clip (6 words, threshold −36 dB, hysteresis 6, hold 100, release 100 ms): 12 transitions, one open and one close per word, shortest gap 0.53 s. The same clip with hysteresis 0 and hold 5 ms: 36 transitions, shortest gap 23 ms, so the clip does test chatter.
- Bypass, bit-exactness, clicks, regrouping, allocation: `tests/gate.rs`, `tests/noise_gate.rs`, `tests/noise_gate_no_alloc.rs`.
- Pipeline: `tests/profiles.rs`. Latency: `pw-dump` ProcessLatency `rate` 0 on `oxitone_input_chain`.
- Render counter (release, Xvfb, llvmpipe), 5 s each: 311 frames with the gate page visible and streaming; 0 with no audio, 0 on the Output page while streaming, 0 minimised while streaming, 0 after the audio stopped; 311 again once restored.
- Cost per quantum of 1024 frames: 14.0 µs (2 channels) and 31.0 µs (8 channels) open; 0.02 µs bypassed (`docs/performance.md`).

## M12: limiter (M), output pipeline
A brickwall limiter at the end of the output chain, so boosts from the EQs, the bass enhancer and (later) auto gain cannot clip.

- **Signal path** per channel group: the detector takes the largest magnitude over the group's channels and computes the gain reduction that keeps it under *Ceiling* (default −1 dB). A sliding-window maximum of that reduction over the lookahead, a release, and a moving average over the same window give a gain that reaches its value by the time the peak leaves the delay line, without stepping. An LFE is limited by a gain of its own, so that it never turns the other channels down and is still held under the ceiling.
- **Lookahead:** Off, 2 ms (default) or 5 ms, one value for the whole plugin. It is latency, and the chain reports it. Off has zero latency: a fast attack, with a clamp at the ceiling as the last resort.
- **Release:** exponential, or *Auto*, which recovers quickly from a single peak and slowly when peaks are dense.
- **True peak:** optional, off by default. A 4× polyphase interpolator adds the values between samples to the detector. It needs a lookahead, and does not change the latency.
- **Changes:** a settings change, a new grouping or bypass must not click, also when the latency changes with it.
- **Meters:** input peak, gain reduction, output peak.
- **UI:** *Ceiling* as the main control and the three meters; under *Advanced*: Lookahead, Release, Auto release, True peak.
- **Pipeline:** output only (input in M16), last in the default order. Bypassed by default; the Music, Movie, Voice and Game built-ins switch it on (Game with lookahead Off), for new installs only. Bypassed, it does no work and adds no latency.
- **Also:** the f32 stall of the shared gain ballistics (D89) is fixed in the dynamics core.

Acceptance criteria
- Ceiling: with lookahead on, random signals, full-scale square bursts and impulses never exceed the ceiling, at 44.1, 48, 96 and 192 kHz, and the computed gain alone does so (the clamp only absorbs rounding). With lookahead Off the output never exceeds it either.
- True peak: with it on, the true peak of the output, measured by an independent meter (the `ebur128` crate), stays under the ceiling within 0.1 dB for band-limited material. Worst-case full-scale signals are measured and recorded.
- Transparency: THD on a sine just below the ceiling is unchanged (the output is bit-identical to the delayed input).
- Release: the time constant is within 5 % of the setting; auto release recovers faster from one peak than from a dense run.
- Latency: reported equals measured (an impulse offline; `pw-dump` and `jack_iodelay` live), and follows lookahead and bypass changes.
- Changing any control, regrouping and toggling bypass keeps the largest sample step within the sine's slope; no allocation on the audio thread over such a run (counting allocator).
- The plugin is in the output pipeline's set only; an input profile that carries its section keeps it.
- Live: a +12 dB EQ boost into the limiter keeps the peak measured at the sink at or under the ceiling.
- Meters are one relaxed store per value. The render counter shows 0 frames while the view is hidden, on another page, minimised, or while audio is stopped.
- The gain ballistics reach their target at long releases (a test that fails on the previous code).
- All existing tests pass; fmt, clippy `-D warnings` and CI are green. Per-quantum costs (best of N, 2 and 8 channels) are recorded in `docs/performance.md`.

Met by (M12; the test session of M11, with the profiles of a +12 dB bell at 1 kHz into the limiter)
- Ceiling, transparency, release, true peak, changes and allocation: `crates/oxitone-dsp/tests/limiter.rs`, `the_gain_alone_keeps_every_sample_under_the_ceiling`, `crates/oxitone-core/tests/limiter.rs` and `limiter_no_alloc.rs`.
- Live ceiling, at the monitor of the sink with its volume at 100 % (D92, Limits): +13.6 dBFS peak with the limiter bypassed; −1.00 dBFS or lower with lookahead Off, 2 ms, 5 ms and true peak, on a sine and on full-scale squares, noise and clicks.
- Latency: `ProcessLatency` 0, 96 and 240 frames for Off, 2 ms and 5 ms, and 0 when bypassed; `jack_iodelay` round trips of 1024, 1120 and 1264 frames against 1024 bypassed.
- Changes: switching lookahead while streaming kept the largest sample step at the sine's slope; bypass stayed within the slope of the unlimited signal.
- Render counter and costs: `docs/performance.md`.
- Ballistics stall: `a_long_release_reaches_its_target`.

## M13: auto gain (M), output pipeline
Level normalisation: quiet and loud material end up at a similar loudness. It sits in front of the limiter, which catches the peaks its boost raises.

- **Measurement:** BS.1770 loudness per channel group, short-term (3 s of 100 ms blocks) with front channels weighted 1, side channels 1.41 and the LFE left out. Blocks under the silence threshold (−60 LUFS) do not enter the window. The crate is chosen by a counting-allocator check and a benchmark of `ebur128-stream` against `ebur128` (D98).
- **Control:** every 100 ms the gain that brings the window's loudness to the target is computed, held to *Max boost* and a fixed maximum cut of 30 dB. The gain moves towards it at most at the *Speed* rate (Slow 1, Normal 3, Fast 6 dB/s) and is frozen while the input is under the silence threshold.
- **Groups:** one analyser and gain per channel group. A group with nothing to measure (an LFE on its own) takes the gain of the first group that has.
- **Volume:** OxiTone Output's volume is applied before the chain, so the measurement takes it out again (D104).
- **Changes:** settings, groupings and bypass must not click and keep what was measured. A chain built anew (plugin order, sample rate) carries on from the gain in use.
- **Meters:** input loudness (short-term) and applied gain.
- **UI:** *Target* (Quiet −23, Normal −18, Loud −14 LUFS), *Max boost* (0–30 dB, default 12), *Speed*, and the two meters.
- **Pipeline:** output only (input in M16), after the bass enhancer and before the limiter. Bypassed by default; the Movie built-in switches it on, for new installs only. No latency. Bypassed, it does no work and the output is bit-identical to the input.

Acceptance criteria
- Pink noise at −40, −23 and −10 LUFS comes out within ±0.5 LU of each target (boost limit permitting), no later than 3 s + |gain| / Speed + 0.5 s after it starts, measured by the `ebur128` crate's own short-term meter.
- The gain never moves faster than the Speed rate and never exceeds Max boost or the maximum cut.
- Turning OxiTone Output's volume down or up changes the level by that much: the gain stays within 0.5 dB.
- Silence and noise under the threshold leave the gain exactly where it was; speech-like pauses do not move a settled gain by more than 0.5 dB.
- The LFE does not influence the measurement; side channels are weighted 1.41; separate groups are normalised separately.
- Changing any control, regrouping and toggling bypass keeps the largest sample step within the sine's slope. A replaced chain's gain is carried over.
- No allocation on the audio thread over a run that changes every setting, regroups and toggles bypass (counting allocator).
- The plugin is in the output pipeline's set only, in front of the limiter; an input profile that carries its section keeps it. Latency stays 0 (`pw-dump`).
- Live: the loudness of a `pw-record` capture of the output, measured offline with `ebur128`, matches the target within ±0.5 LU.
- The render counter shows 0 frames while the view is hidden, on another page, minimised, or while audio is stopped.
- All existing tests pass; fmt, clippy `-D warnings` and CI are green. Per-quantum costs (best of N, 2 and 8 channels) are recorded in `docs/performance.md`.

## M14: compressor (M), output pipeline
Evens out loud and quiet passages ("night mode"). Feed-forward, on the core's `Dynamics` stage, with no latency.

- **Signal path** per channel group: the detector takes the largest magnitude over the group's channels (the LFE left out) through a high-pass in the sidechain (default 80 Hz, so bass does not pump the level), then its peak or its mean square over 10 ms (*RMS*, default). The level goes through a soft-knee curve (*Threshold*, *Ratio*, *Knee*), the gain change is smoothed with *Attack* and *Release* in dB, and the same gain reaches every channel of the group.
- **Make-up gain:** *Auto* (default) gives back what the static curve takes at −18 dBFS; otherwise the user sets it.
- **Volume:** thresholds are levels of the material, so OxiTone Output's volume is taken out of the detected level (D104).
- **Changes:** settings, groupings and bypass move the gain smoothly, without a crossfade or reset, which would pump.
- **UI:** *Amount* (Light, Medium, Strong: threshold, ratio and knee) as the main control, the transfer curve with a live dot, a gain-reduction meter and, under *Advanced*, every parameter.
- **Pipeline:** output only (input in M16), after auto gain and before the limiter (D105). Bypassed by default. The Movie and Voice built-ins switch it on at Medium, for new installs only. No latency. Bypassed and settled, it does no work and the output is bit-identical to the input.

Acceptance criteria
- The static curve matches theory within 0.1 dB, with hard and soft knee, for both detectors.
- Attack and release time constants are within 5 % on tone bursts of constant magnitude with the peak detector (the RMS window adds its own 10 ms).
- A step change of the sidechain high-pass, and every other control change, regrouping and bypass toggle, keeps the largest sample step within the sine's slope. Switching on does not raise a loud signal by more than 1 dB over its settled level.
- Auto make-up leaves a −18 dBFS signal at −18 dBFS within 0.1 dB.
- Volume ahead of the chain at 100 %, −18 and −36 dB gives the same gain reduction and make-up within 0.1 dB.
- The LFE does not influence detection and receives its group's gain; groups are compressed separately.
- No allocation on the audio thread over a run that changes every setting, regroups and toggles bypass (counting allocator).
- The plugin is in the output pipeline's set only, between auto gain and the limiter; an input profile that carries its section keeps it. Latency stays 0.
- Live: a tone through OxiTone Output measures the level the curve predicts, at more than one volume.
- The render counter shows 0 frames while the view is hidden, on another page, minimised, or while audio is stopped.
- All existing tests pass; fmt, clippy `-D warnings` and CI are green. Per-quantum costs (best of N, 2 and 8 channels) are recorded in `docs/performance.md`.

Met by (M14; the test session of M13, with the compressor alone on the Flat output profile and a 1 kHz tone at −9 dBFS peak into OxiTone Output)

- `oxitone-dsp/tests/compressor.rs`: the static curve for both detectors and knees, attack and release, the reference level, switching on, a group within a larger channel table, the bit-identical rest state and a non-finite sample.
- `oxitone-core/tests/compressor.rs`, `compressor_no_alloc.rs` and `profiles.rs`: make-up, changes, regrouping and bypass without clicks, volume, LFE and groups, allocation, the pipeline's plugin set and order, and the built-ins.
- Live: at *Medium* the sink monitor read −13.01, −31.08 and −54.95 dBFS peak at 100, 50 and 20 % volume (predicted −13.00, −31.07, −54.95) and −9.00 bypassed. Toggling bypass and *Amount* during a capture kept the sample step within the tone's slope, with a highest peak of −8.83 dBFS. `pw-dump` showed no added latency.
- Render counter over 5 s: 312 frames with the view visible and streaming, 0 with the audio stopped, on another page, minimised or hidden.

## M15: noise reduction (M), input pipeline
Removes steady and intermittent noise (fans, air conditioning, typing) from a microphone with RNNoise, a small recurrent network.

- **Engine:** an `oxitone-rnnoise-sys` crate builds RNNoise 0.2 statically with its model embedded and x86 run-time CPU detection (SSE4.1, AVX2). The model is chosen by comparing 0.2, the pre-0.2 model (commit `1cbdbcf1`) and `nnnoiseless` on speech mixed with keyboard and fan noise.
- **Signal path:** one state per channel. A preallocated FIFO turns quanta of any size into RNNoise's 480-frame blocks. `rubato` resamplers are created only when the graph rate is not 48 kHz.
- **Latency:** the whole delay (block, the network's overlap and lookahead, resamplers) is reported while the plugin is on, and 0 when bypassed.
- **Strength:** a wet/dry mix of the denoised signal with the input delayed to match, default 100 %.
- **Voice activity:** the network's speech probability is published as a meter.
- **UI:** the plugin's bypass switch, *Strength* and a voice-activity bar.
- **Pipeline:** input only, first in the default order, before the noise gate. Bypassed by default.

Acceptance criteria
- On speech mixed with fan noise, the noise floor between words drops by at least 20 dB and the speech level changes by at most 1 dB.
- The reported latency equals the measured latency, at 48 kHz and at other rates.
- Any quantum size gives the same output; settings and bypass changes make no click.
- No allocation on the audio thread over a run that changes Strength, regroups and toggles bypass (counting allocator).
- CPU per channel is recorded and the AVX2 kernels are confirmed to run.
- The packages gain no new runtime dependency.
- The plugin is in the input pipeline's set only, first; output profiles keep its section.
- The render counter shows 0 frames while the view is hidden, on another page, minimised, or while audio is stopped.
- All existing tests pass; fmt, clippy `-D warnings` and CI are green. Per-quantum costs (best of N, 2 and 8 channels) are recorded in `docs/performance.md`.

Met by (M15; live on Xvfb, PipeWire 1.0.5 and WirePlumber 0.4.17, a virtual mono microphone and the release build)

- `oxitone-rnnoise-sys/tests/rnnoise.rs`: no `malloc` while processing, and AVX2 picked on a CPU that has it.
- `oxitone-dsp/tests/denoise.rs` and `denoise_no_alloc.rs`: latency at six rates, the noise floor, the dry signal at strength 0, any block size, channel independence, bad samples and allocation.
- `oxitone-core/tests/noise_reduction.rs`, `noise_reduction_no_alloc.rs` and `profiles.rs`: switching and strength changes without clicks, latency, allocation, the pipeline's plugin set and order.
- Live, speech with air-conditioner noise (the fan clip, D111) at 5 and 15 dB SNR into the microphone: the floor between words fell by 86 and 68 dB, and the speech level changed by −0.28 and −0.13 dB.
- Live latency: 1440 frames reported and measured at 48 kHz; 1764 reported and 1763 measured at 44.1 kHz, where the network's filtering moves the correlation peak by a sample.
- Packages: the same linked libraries as before.
- Render counter over 5 s: 309 frames with the view visible and streaming, 0 with the audio stopped, on another page, minimised or hidden.

## M16: mic auto gain and compressor (S), input pipeline
A talker comes out of OxiTone Input at a steady loudness, whether close to the microphone or far from it. Reuses the auto gain (M13), compressor (M14) and limiter (M12).

- **Pipeline:** the three plugins join the input chain after the equalizers, in that order, bypassed by default.
- **Voice defaults**, used by the input pipeline for a plugin a profile holds no settings for:
  - Auto gain: target −20 LUFS (a new *Voice* target), *Speed* Fast, and enough *Max boost* for a talker at −40 dBFS.
  - Compressor: *Medium*, sidechain high-pass at 100 Hz.
  - Limiter: ceiling −1 dB, lookahead 2 ms.
- **Pauses:** auto gain holds its gain, and measures nothing, while the noise gate ahead of it is closed or the input is under the silence threshold.
- **Built-in:** a new input profile, *Microphone*, with noise reduction, noise gate, auto gain, compressor and limiter on, for new installs only.
- **Engine:** our own auto gain. webrtc-audio-processing's AGC2 is considered only if it falls short on speech, after asking.

Acceptance criteria
- A test talker (recorded speech) at −40 and −15 dBFS RMS comes out of OxiTone Input, with the *Microphone* profile, within ±1 LU of the target, measured by the `ebur128` crate's or `ffmpeg`'s integrated loudness once the gain has settled.
- No pumping in pauses: with a settled gain, a pause moves it by at most 0.5 dB, with room noise above the silence threshold and the gate closed, and with no gate and noise under the threshold.
- The input pipeline has the three plugins after the equalizers; output profiles and defaults do not change.
- No allocation on the audio thread over a run of the input chain (counting allocator).
- End-to-end CPU and latency of the full input chain (noise reduction, gate, auto gain, compressor, limiter) are recorded in `docs/performance.md`; the reported latency equals the measured one.
- All existing tests pass; fmt, clippy `-D warnings` and CI are green.

Met by (M16; live on Xvfb, PipeWire 1.0.5 and WirePlumber 0.4.17, a virtual mono microphone and the release build)

- Talker: five LibriVox sentences from Debian's `pocketsphinx-testdata`, twice over with 1.5 s pauses and room noise at −55 dBFS. At −40 and −15 dBFS active RMS (−41 and −16 LUFS), OxiTone Input measured −20.6 and −20.3 LUFS integrated from 10 s on (`ffmpeg`'s `ebur128`), and −20.8 and −19.7 LUFS over the whole clip.
- Pauses: offline through the same chain, the gain moved 0.00 dB over 15 s pauses with noise from −65 to −30 dBFS. `oxitone-core/tests/voice_chain.rs` covers the gate, the silence threshold and reopening, with the chain without a gate as the negative control.
- Pipeline, defaults and built-ins: `tests/profiles.rs`, `presets.rs` and `plugin.rs`. Gated groups: `oxitone-dsp/tests/auto_gain.rs`. Allocation: `tests/voice_chain_no_alloc.rs`.
- Latency: 1536 frames reported (`pw-dump`) and measured (chirp pulses recorded before and after the chain) at 48 kHz.
- CPU: `docs/performance.md`.

## M17: stem removal, feasibility and engine choice (M)
Can Demucs remove vocals, drums, bass, guitar, piano or other from what is playing, for playing along, and with how much delay? The result is measurements and a decision, not a plugin.

- **Reference:** `github.com/adefossez/demucs` v4.1.0 with `htdemucs_6s`, weights from the author's Hugging Face repository. The weights are never committed: their licence is unclear and probably non-commercial.
- **Crate:** `oxitone-stems` wraps `demucs-core` (`github.com/nikhilunni/demucs-rs`) at a pinned commit and has a benchmark binary, `stems-bench`. The app does not depend on it.
- **Engines:** Burn on Vulkan and CUDA (f32 and f16), Burn's CPU backends, and ONNX Runtime on the CPU.
- **Hardware order:** Nvidia GPU, Intel CPU, AMD GPU, AMD CPU. Nothing may need root.

Acceptance criteria
- With the real weights and a full 7.8 s window, every stem is within 1e-3 of the official code.
- The window length is a parameter, and shorter windows match the official code with `use_train_segment=False` within 1e-3.
- Best and 99th percentile time per pass after warm-up, first-use time, and peak RAM and VRAM are recorded for windows of 7.8, 5, 3 and 2 s.
- Streaming is simulated offline for those windows and lookaheads of 0.25, 0.5 and 1 s, on at least three freely licensed tracks, and compared with full-window separation (SI-SDR per stem). Listening clips exist for the promising settings.
- Binary size, clean build time, run-time libraries and the minimum Rust version are recorded.
- One GPU engine and one CPU engine are chosen, each with a window, hop and lookahead. Vulkan is preferred unless CUDA is at least 1.5 times as fast. The 99th percentile pass stays below 70 % of the hop.
- Decisions are in `docs/decisions.md` and measurements in `docs/performance.md`. All existing tests pass; fmt, clippy `-D warnings` and CI are green.

Met by:
- **Correctness:** `tools/measure.sh compare` with the real weights on two tracks, table in `docs/performance.md`. Vulkan with D127's patch stays within 4e-6 and ONNX Runtime within 1e-4 at every window. **Not met by CUDA** (up to 3.1e-3); it is offered all the same (D126).
- **Speed and memory:** `stems-bench speed` on an RTX 3080 Ti and an i7-14700KF. At 5 s, medians of 123 ms (CUDA), 280 ms (Vulkan) and 586 ms (ONNX Runtime).
- **Streaming quality:** `tools/stream.py` on three tracks, against offline separation.
- **Listening test:** the user found all clips very reasonable, piano less effective but still very acceptable, and agreed with the 5 s default.
- **Build cost:** `tools/build.sh`.
- **Choice:** CUDA and Vulkan, with ONNX Runtime on the CPU as the fallback. 5 s window, 0.1 s lookahead, for a calculated delay of 0.53, 0.95 and 1.9 s (D126, D129, D130).

Open:
- How the CPU engine gets its model on a user's machine: the ONNX files are exported from the weights with Python, one per window length, and cannot be shipped because of the weights' licence.

## M18: stem removal, streaming engine (L)
`oxitone-stems` gains everything between the audio callback and the network: rings, a worker, resampling, engine start, calibration and parameters. There is no plugin and no UI (M19), and the app still does not depend on the crate.

- **Burn:** D127's patch builds in CI. CUDA and Vulkan are in one build and picked at run time.
- **Engine start:** nothing loads when the app starts. CUDA fails cleanly without the toolkit. Autotune, kernel and driver caches live in the user's cache folder. Each engine passes a self-test against a stored result before use.
- **Streaming:** the audio thread writes a lock-free ring and wakes a low-priority worker with one `eventfd` write per hop. The worker resamples to and from 44.1 kHz and crossfades hops. Output is the delayed original minus each stem times its removal amount.
- **Late worker:** crossfade to the delayed original, with the delay unchanged.
- **Calibration:** the shortest hop whose 99th percentile pass stays below 70 % of it.
- **Parameters (D132):** engine, window, hop, lookahead, crossfade, shifts, and an amount per stem. The delay each setting gives is reported, and settings the machine cannot keep up with are flagged.
- **CPU model:** a way to get the ONNX model onto a user's machine without shipping weights.

Acceptance criteria
- With a test model whose stems are zero, the output is the input delayed by exactly the reported latency.
- No allocation, lock or log in `process`; the only system call is the `eventfd` write.
- One hour without a late hop on the RTX 3080 Ti, with each engine. The measured delay is recorded.
- Changing a stem's removal amount is a gain ramp with no new pass.
- Every parameter can be changed while audio plays, without a click or a crash.
- All existing tests pass; fmt, clippy `-D warnings` and CI are green. Decisions are in `docs/decisions.md` and measurements in `docs/performance.md`.

Met by
- **One hour without a late hop:** 14210 passes on CUDA and 7105 on Vulkan, on an otherwise idle desktop.
- **Exact delay, no clicks, gain ramps, late workers, failing engines:** `tests/stream.rs`, at 44.1, 48 and 96 kHz. **No allocation:** `tests/no_alloc.rs`. **System calls:** `strace` on CUDA.
- **With the real engines:** `stems-bench play`, see "Streaming stem removal" in `docs/performance.md`. At the defaults the delay is 582 ms on CUDA and 1013 ms on Vulkan.
- **CPU model:** graphs without weights in the crate, filled from the safetensors file (D141).
- **For M19:** the app needs the crate's `[patch.crates-io]` lines (D133, D145) and `panic = "unwind"` (D143).

## M19: stem removal, plugin and UI (L), output pipeline
Removes vocals, drums, bass, guitar, piano or other from what is playing, for playing along. M18's engine becomes a plugin with an amount per instrument, the settings of D132, and a way to get the model onto the user's machine. Work for AMD cards is M20.

Answers from the user
- **Model:** a download button that checks the SHA-256. The model is never bundled, and the user is told about its unclear, probably non-commercial licence.
- **ONNX Runtime:** bundled in the packages.
- **More than two channels:** all of them are processed.
- **Package size:** the engines stay in the one package. A separate one is looked into only if the size becomes an issue.

Plugin
- **Place:** output pipeline only, bypassed by default, first in the default order, because the model was trained on unprocessed music.
- **Settings (D132):** an amount per stem from 0 to 100 %, engine, window (2, 3, 5 or 7.8 s), hop, lookahead, crossfade, shifts (1 to 4), and a calibrate button. Defaults are the engine crate's.
- **One engine:** a host that outlives the chains owns the worker and the engine. Chains come and go around it, so that a new rate, layout or order never loads anything, and two chains during a reorder share one stream.
- **Channel groups:** amounts belong to the group. Everything else is one value for the whole plugin.
- **Surround:** channels are separated in pairs, one pass each, and the hop grows with their number. Every channel has the same delay.
- **Bypass:** nothing loads at start-up or while bypassed (D130). Bypassing frees the engine and its memory. The delay is reported while the plugin is on and is 0 when bypassed.
- **Panics:** the app unwinds, and a hook ends it for a panic on any thread that is not the engine's.

UI
- An amount per instrument, the engine settings, and the resulting delay in milliseconds, which follows the settings.
- States: model missing, downloading, loading, settling, running, too slow (with the shortest hop that fits), failed (with the reason). The original plays in every state but running and too slow.
- CUDA can be chosen only where the toolkit is found, with a note on its numeric difference (D126). AMD and Intel GPUs are described as untested (D144).
- A page in `docs/manual`.

Acceptance criteria
- Live through PipeWire on the RTX 3080 Ti, with CUDA and with Vulkan: the measured delay equals the reported ProcessLatency, and 30 minutes pass without a late hop on an otherwise idle desktop.
- Live on the CPU engine: the delay is measured, and late hops are recorded over 10 minutes.
- Amounts, every setting, bypass, reordering, and a change of profile, device or rate all work while audio plays, without a click or a crash. The engine loads only when engine or window changes.
- The app's start-up time and its memory use with the plugin bypassed do not change measurably against develop.
- No allocation, lock or log on the audio thread, and no system call in the plugin except the `eventfd` write.
- A missing model, a missing toolkit, a missing GPU, full card memory and a panicking engine each leave the original playing and show a reason.
- Profiles round-trip the settings, and old profiles load unchanged.
- The render counter shows 0 frames while the view is hidden, on another page or minimised, or while audio is stopped.
- The `.deb`, `.rpm` and AppImage build and start on systems without CUDA, Vulkan or ONNX Runtime.
- All existing tests pass; fmt, clippy `-D warnings` and CI are green. Dependabot reports nothing new.

Met by (details in `docs/performance.md`, "Stem removal in the app")
- **Delay and long runs:** measured equals reported, to the frame, on all three engines, at three rates and in 5.1. No late hop in 30 minutes on CUDA and on Vulkan, on an otherwise idle desktop, and none in 10 minutes on the CPU.
- **Changes while playing:** a sine recorded through every change showed no click. Device changes and forced rates interrupt the audio as they do without the plugin.
- **Start-up and memory:** no measurable difference with the plugin bypassed.
- **Audio thread:** `tests/no_alloc.rs`, `tests/plugin_no_alloc.rs` (six channels, reorder, bypass) and `strace`.
- **Failures:** each one provoked live; the original kept playing and the view gave the reason.
- **Profiles:** `tests/plugin.rs`.
- **Rendering:** 0 frames while hidden and with an unchanging view. Minimised was not tried, because the test display has no window manager; the view draws nothing by itself in any state.
- **Packages:** built and installed in CI.
- **Not fully met:** bypassing frees the engine's memory, but on Vulkan Nvidia's driver keeps about 1 GB of its own until the program ends (D148).

## M20: stem removal on AMD and Intel GPUs, groundwork (S)
The project has no such card (D144). This milestone builds what does not need one, on D144's assumptions, and leaves the rest as a list that a contributor can work through. It comes after M19, so that contributors can test in the app.

**Without the card**
- **Report:** `stems-bench report` runs everything a contributor should send, in one command: the card, driver and Vulkan version, the self-test's largest difference per window, first and later start times, 60 s of `play` with pass times and late hops, the slowest passes of the first 100 hops with their number, and the result of `calibrate`. It writes one text file without user names, paths or serial numbers, and sends nothing.
- **A refused engine still tells something:** the report continues after a failed self-test and prints the difference per stem and the kernels autotune chose, which is what finding D127's kernel needed. Since D165 a refused tuning is made anew, at most twice, so it prints them for every attempt.
- **Choice of card:** a machine with a built-in and a separate GPU uses the separate one. The report lists every card found and which one was used, and documents how to choose another (`CUBECL_WGPU_DEFAULT_DEVICE`).
- **Mesa in general:** a self-test on lavapipe, Mesa's Vulkan on the CPU, behind a switch of `stems-bench` only. It checks the kernels under Mesa, but neither RADV's compiler nor speed. If it does not run there, that is written down and the switch dropped.
- **Guide:** `docs/gpu-support.md` with what is known, what is assumed, how to build and run the report, how to read it, and the steps below. An issue template asks for the report.
- **In the app:** the manual names the tested card and says that others are untested. The engine list does not hide them.

**With the card, for a contributor**
1. Run the report on the Vulkan engine. If the self-test passes at every window, correctness is settled.
2. If it fails at all three attempts (D165), leave out autotune's matmul strategies one at a time, as D127 and D163 did, and add the faulty one to `vendor/burn-cubecl`, with a patch file. `DoubleUnit` and `OrderedDouble` are gone already. Each engine, model and window has its own tuning (D164), so each has to pass on its own.
3. Check whether passes slow down once after a start. If they do not, limit the 30 unheard hops to Nvidia (D140).
4. Stream for one hour without a late hop, and record hop, delay and memory in `docs/performance.md`.
5. Only if Vulkan turns out wrong or too slow on AMD: try Burn's `rocm` backend as another engine. It needs AMD's ROCm libraries on the user's machine, as CUDA needs its toolkit, and has not been tried.

Acceptance criteria
- On the RTX 3080 Ti the report agrees with the figures in `docs/performance.md`, and it completes when the self-test is made to fail.
- The report contains no user name, home folder or serial number.
- Someone who has not worked on the crate can follow the guide from a fresh clone to a finished report.
- No statement anywhere says that AMD or Intel GPUs work. All existing tests pass; fmt, clippy `-D warnings` and CI are green.

Met by (details in `docs/performance.md`, "Report for other graphics cards"; decisions D166 to D168)
- **Agreement:** self-test, pass times, delay, late hops and even the place of the slow passes are what was recorded before.
- **Failures:** the report was completed with a self-test made to fail and without a card.
- **Privacy:** a test, and a search through the finished reports. It does name the card, driver, processor, distribution and kernel.
- **Mesa:** the self-test passes on lavapipe at 2, 3 and 5 s with both models. At 7.8 s lavapipe does not allow a buffer that long. The switch stays.
- **Guide:** the build was followed from a fresh clone, and the report run from it. Nobody new to the crate has tried the guide yet.
- **Choice of card:** tested with made-up lists only, for lack of a computer with two cards.
- **Changed on the way:** a Vulkan tuning belongs to one card now, so Vulkan tunes itself once more (D167). CI also checks the build that contributors make.

## M21: four stems as an option (M)
The stem removal plugin offers the official `htdemucs` with four stems (vocals, drums, bass, other) besides `htdemucs_6s`. Guitar and piano are then part of other. The user decided to add it as an option without comparing the two first.

It is not a lighter model: 42.0 M parameters against 27.4 M, and about 15 % longer per pass (official code, random weights, i7-14700KF: 700 against 610 ms at 5 s, 358 against 314 ms at 3 s). The manual says so. A shorter window is what makes stem removal lighter.

Model
- **Setting:** six or four stems, one value for the whole plugin, like the engine. Six stays the default, and old profiles load unchanged.
- **Amounts:** the view shows only the stems the model has. The amounts for guitar and piano are kept and come back with the six-stem model.
- **Change of model:** loads the engine again, like a change of window, without a click. The original plays meanwhile.
- **Download:** each model has its own file, SHA-256, size and licence note, and its own missing state. Weights are never committed or bundled.
- **Engine:** the number of stems comes from the model instead of the constant `STEMS`. The self-test's stored results and the ONNX graphs without weights exist for each model and window.

Quality settings
- Window, lookahead, hop, crossfade and shifts have been the user's to set since M19 (D132), and stay so for both models. Nothing that trades quality against delay or load is fixed in the code without a setting; anything found is made one or listed with the reason.
- The defaults are the best values found on the RTX 3080 Ti and i7-14700KF (D129): a window of 5 s, 0.1 s of lookahead, 0.05 s of crossfade, one shift, and a hop of 0.25 s on CUDA, 0.5 s on Vulkan and 1.05 s on the CPU. The four-stem model uses the same, with a longer hop only on an engine that does not keep up.
- A button puts these defaults back for the chosen engine and model, and leaves the amounts alone.
- Each setting's text in the view and the manual says what it costs and what it gives: quality, delay or load.

Acceptance criteria
- Every stem of the four-stem model is within 1e-3 of the official code at every window, on Vulkan and ONNX Runtime. CUDA's difference is recorded (D126).
- With the six-stem model, output, delay and pass times are the same as before.
- Live with the four-stem model on all three engines at its defaults: the measured delay equals the reported one, and 30 minutes on CUDA and on Vulkan and 10 on the CPU pass without a late hop.
- Changing the model, any quality setting, or going back to the defaults while audio plays gives no click or crash, and there are never two engines at once.
- Profiles round-trip the model and every setting. A missing or damaged file for either model leaves the original playing and shows the reason.
- No allocation, lock or log on the audio thread. The growth of the program and packages is recorded.
- All existing tests pass; fmt, clippy `-D warnings` and CI are green.

Met by (details in `docs/performance.md`, "Four stems"; decisions D157 to D161)
- **Accuracy:** at most 1.1e-6 from the official code on Vulkan and 8.8e-5 on ONNX Runtime. CUDA differs by up to 1.5e-3, less than with six stems.
- **Six stems:** the same delay and the same pass times as before on all three engines.
- **Live:** 30 minutes on CUDA and on Vulkan and 10 on the CPU without a late hop. On Vulkan this took a second run: the first had two late hops, 22 s after the stems were first heard. That is the first start with a driver cache that is not filled yet (D140), and `develop` does the same with six stems. Measured delay equals reported, to the frame.
- **Changes while playing:** a sine recorded through every change showed no click, and the card never held more than one engine.
- **Failures and profiles:** a missing, damaged and truncated file of each model, live; `tests/plugin.rs`.
- **Audio thread:** `tests/no_alloc.rs` changes models as it runs; `strace` shows one `write` per hop.
- **Defaults:** the same for both models. No engine needs a longer hop for four stems.
- **Found on the way, not fixed:** a fresh tuning on CUDA can choose kernels that calculate wrongly. The self-test refuses the engine, but the choice stays on disk until the cache is deleted. It concerns both models and is older than M21. Fixed since: D163 to D165, and "Bad tunings on CUDA" in `docs/performance.md`.

## M22: notice a change of the graph's rate at once (S)
Under PipeWire 1.6.12, forcing another rate while audio plays (`pw-metadata -n settings 0 clock.force-rate 96000`) reaches OxiTone's control side late. The chain for the new rate is prepared only when some other event arrives, seconds later, and the audio passes unprocessed until then. This was found during M19 and is older than it. With PipeWire 1.0.5, M6 found no such fault.

- **Cause:** the process callback stores the rate in an atomic (`crates/oxitone-pw/src/filter.rs`), and `update_chain_rate` in `pipeline.rs` reads it only during a reconciliation. PipeWire 1.6 changes the rate without the filter's state change that used to start one.
- **Fix:** the control side is told by an event, for both pipelines. No polling and no timers. The audio thread does not allocate, lock or log. If it has to signal, that is at most one system call per change of rate.

Acceptance criteria
- Live in a PipeWire session of its own with null sinks, back and forth between 44.1, 48 and 96 kHz during playback: both pipelines prepare their chain at once, with no other event, and the time it takes is recorded.
- The same with stem removal on: the reported delay is right after each change, and the engine is not loaded again.
- `strace` shows no system call from the plugin host on the audio thread while the rate stays the same.
- A test covers it where one is feasible. The decision is in `docs/decisions.md`. All existing tests pass; fmt, clippy `-D warnings` and CI are green.

Met by (details in `docs/performance.md`, "Changes of the graph's rate"; decision D162)
- **Cause, more exactly:** the filter's state does change under 1.6, but the reconciliation this starts runs before the first cycle at the new rate. Every chain was prepared for the rate before.
- **Time:** both chains are ready 7 to 11 ms after the command, 1 to 2 ms after the filter runs again.
- **Stem removal:** reported and measured delay are equal after each of five changes, and the engine is loaded once.
- **Audio thread:** one `write` per pipeline and change, none while the rate stays the same.
- **Tests:** `rate::tests` in `oxitone-pw`: only a change raises the signal, and a change on another thread wakes a main loop that nothing else wakes. No test runs a real filter, because CI has no PipeWire server.

## M23: full code review, hardware warnings and credits (L)
The user asked for one review of the whole program once the open work is in, with the README and the documentation brought up to date at the end. It comes after M20, so that it covers the groundwork for AMD and Intel cards, and before the listening tests, so that they hear the final code.

**1. Review**
- **Known already:** a hop that *Calibrate* has just set can be reported as too slow seconds later (M20, `docs/performance.md`). Changing it changes the delay, so the user decides.
- **Scope:** every crate, the UI, the packaging scripts and CI. Of the vendored crates, only our own patches.
- **What to look for:** bugs; performance (audio thread, memory, start-up, redraws); code that can be simpler and more elegant, beginning with the largest files (`ui/mod.rs`, `pipeline.rs`); and the GUI (clarity, consistency, keyboard and screen reader use, narrow windows, both colour schemes).
- **Result first:** `docs/review.md` lists each finding with its place, what it causes, the proposed change and its size. The user chooses among the GUI changes, with a picture of each, and among anything that changes sound, delay, profiles or defaults. Bugs and simplifications that change none of these are fixed without asking.
- **Fixes:** small commits, grouped into one PR per area. A bug gets a test that fails without the fix, where one is feasible. A performance change is measured before and after, and dropped if it gains nothing.

**2. Documentation in the code**
- Each crate and module begins with a few lines: what it is for, how it fits in, and which thread runs it. Types and functions that are not obvious get a sentence. No comment repeats the code. The rule on comments in `CLAUDE.md` is widened to allow this.
- **Code that could not be tested says so where it stands**, in one form that can be searched for (`UNTESTED:`): what is done, what is known to work, what is known not to, what nobody knows, and what is left to do. This is needed above all for AMD and Intel cards (M20, D144), but also for real sound cards, 5.1 and older PipeWire versions where they apply. Each note about a card points to its step in `docs/gpu-support.md`, which stays the one full list for contributors.

**3. Warning on unsupported hardware**
- Stem removal on a GPU engine with a card that nobody has tested shows a clear, visible warning, not only a tooltip: the card's name, that OxiTone was not tested on it, and that the CPU engine is the better tested way. A button switches to the CPU engine.
- It comes before the engine is loaded for the first time on that card, and stays in the view while the engine is in use. It does not block: the user can go on, which is how reports from other cards come about (D144).
- Whether a card counts as tested comes from a short list in one place in the code, so that a contributor's report can extend it. The software renderer (`llvmpipe`, `lavapipe`) counts as untested. If no card can be used at all, the message offers the CPU engine as well.
- The text does not promise more than is known: the CPU engine too was only measured on one processor, and it needs a fast one.

**4. README, documentation and credits**
- **`docs/Credits.md`**, linked from the README and the manual. In one part, projects whose code was ported, adapted or included, each with what was taken, where it is and its licence. In another, every library used directly, with its licence. The model's authors and the published formulas are credited too. The list is made from the manifests and a search through the code, not from memory. To start with:
  - included or patched: RNNoise, `burn-cubecl`, `cubecl-wgpu`, ONNX Runtime (in the packages);
  - used for stem removal: Demucs (HTDemucs) and its authors, `demucs-core` from demucs-rs, Burn, CubeCL, `ort`;
  - all other direct dependencies, such as Slint, `pipewire-rs`, `rubato`, `ebur128`, `rtrb`, `tiny-skia` and `zbus`;
  - formats and formulas: Equalizer APO, AutoEQ, the RBJ Audio EQ Cookbook.
- **EasyEffects is not named as an inspiration** anywhere: the README's two mentions go, and entries in `docs/decisions.md` that lean on it give OxiTone's own reason. The one exception (user): `docs/Credits.md` credits it as a source for the Equalizer APO import, because `apo.rs` follows its `equalizer_apo.cpp`, conversion values included. The comments in `apo.rs` and D29, which say what was taken, stay.
- **Licences:** the packages carry every notice that the licences ask for. What is missing is added.
- **README:** rewritten for what OxiTone is today. It still describes an equalizer and the first stage of a larger app, and its status ends at M7. The package descriptions and AppStream data are changed to match, and the screenshots renewed if the view changed.
- **Everything else:** the manual, `architecture.md`, `performance.md`, `decisions.md`, `releasing.md` and `crates/oxitone-stems/README.md` are read against the code, and what no longer holds is corrected.

Acceptance criteria
- Every finding in `docs/review.md` is marked fixed, declined with a reason, or left for later with a place in this plan.
- Output is bit-identical to before for every plugin where no intended change was made, and no benchmark or pass time is slower beyond its noise.
- Searching for `UNTESTED:` finds every part that `docs/gpu-support.md` lists as open in the code, and each note says what is done, known, unknown and left to do.
- With a card that is not on the list (simulated in a test, and live by leaving the RTX 3080 Ti off it), the warning appears before the first load and its button changes to the CPU engine. With the tested card it never appears.
- `docs/Credits.md` names every direct dependency in the manifests and every included or ported piece of code, each with its licence. A check in CI fails if a direct dependency is missing.
- No text names EasyEffects as an inspiration, and `docs/Credits.md` credits it for the Equalizer APO import. No statement says that an untested card works.
- All existing tests pass; fmt, clippy `-D warnings` and CI are green.

Met by (details in `docs/review.md` and in `docs/performance.md`, "After the code review (M23)"; decisions D169 to D177)
- **Findings:** each has its final status. The user chose all six GUI proposals, a tenth to spare for *Calibrate*, and a gain of its own for each group; the balance of the device's volume stays.
- **Output and speed:** 104 recorded outputs are bit-identical. No plugin or pass is slower beyond noise, except the idle limiter, by 0.2 to 0.5 µs of 21 333.
- **`UNTESTED:`** covers the six steps of `docs/gpu-support.md`, and real sound cards and layouts beyond stereo.
- **Warning:** with the RTX 3080 Ti off the list it appeared before anything was loaded, on Vulkan and on CUDA, and its button changed to the CPU engine. With the card on the list it did not appear. Without a Vulkan driver it says that none can be used.
- **Credits:** `packaging/notices.py check` in CI; the packages carry the notices of all 463 linked libraries.
- **Open:** a real download, two screens of different scale, a real screen reader and Wayland were not tried.

## M24: recorder (M), output pipeline
A plugin that saves what is played to a file, as WAV, FLAC, MP3 or Ogg Vorbis, with an option to include the input (user).

Acceptance criteria
- Every format is read by an independent decoder with the right rate, channels, order and length, and at the level that was played.
- The audio passes unchanged, and the audio thread allocates and waits for nothing, whether a recording starts, runs or stops.
- A new plugin order goes on in the same file without a gap or a click; a new rate or layout goes on in a second file.
- Quitting completes the file.
- With the input included, output and input keep in step for as long as the recording runs, the mix does not clip, and the microphone runs only then.
- It adds no system library and no build tool.
- fmt, clippy `-D warnings`, the tests and the check of the credits are green.

Met by (`crates/oxitone-recorder/tests`, and live with PipeWire 1.0.5 and null sinks)
- **Formats:** ffmpeg reads all four at 16 to 192 kHz with 1, 2 and 8 channels. Live, WAV, FLAC and MP3 were within 0.001 dB of the tone that was played, Ogg Vorbis within 0.1 dB. Floating point WAV is bit-exact.
- **Changes while recording:** dragging the plugin and a change to 96 kHz, live. A pause of the output, a stop during one, and SIGTERM too.
- **Input:** with a virtual microphone, live: both tones at their levels, the input pipeline switched on in the middle of a recording, and its volume changed. The node is gone after the recording.
- **Speed:** see `docs/performance.md`.

**Not tested:** two real devices with clocks of their own, the folder dialog, a real sound card, a disk that is full or stalls (only simulated, by an unusable folder and by playing faster than real time), and WAV beyond 4 GiB as a whole file (only its header).

## Issue #72: visualizer (S)
A live spectrum with the waveform on top of it, always visible at the top of the window, with a switch and an adjustable height (user).

Acceptance criteria
- It shows the pipeline of the tab, after the last plugin, on every plugin's page, and always across the whole window.
- Green, yellow and red tell how close the sound is to clipping, and a clipping signal shows red.
- The switch and the height are kept for the next start. Whatever the height, the rest of the window stays usable.
- The audio thread allocates and waits for nothing for it, and does nothing while it is hidden.
- No frames are rendered while it is hidden, the window is minimised, or nothing plays.
- fmt, clippy `-D warnings`, the tests and the check of the credits are green.

Met by (tests in `scope.rs`, `spectrum.rs` and `src/ui/visualizer`, and live under Xvfb with PipeWire 1.0.5 and a null sink)
- **Live:** music at three levels, the last beyond full scale; the switch; dragging the handle in a small and a large window; the handle by keyboard; both tabs; the least window size; minimising; SIGTERM and a new start.
- **Frames in 5 s:** 255 to 307 while it plays, 0 with the visualizer off on the graphic EQ's page, 0 minimised, 0 with nothing playing.
- **Speed:** see `docs/performance.md`.

**Not tested:** a real screen and graphics card, a scaled display, Wayland, more than two channels live, and the input pipeline with audio.

## Listening tests
Done by the user on 23 and 24 December 2026, with a Scarlett 2i2 in stereo, the merged M23 and CUDA unless noted. One listener, a few songs.

| What | Heard |
|---|---|
| Vocals removed | 99 % gone. Guitars slightly damaged, but acceptable; piano, bass and drums good |
| Guitar removed | Basically gone. The rest a bit muddy, with a fair bit of top end lost |
| Guitar at less than 100 %, to play along | 70 % useless, 80 % not enough, 85 % ok, 90 % useful, 95 % too much |
| One, two and four shifts | Four: guitars better, a little more voice left. Two: not commented on |
| Window of 7.8 s against 5 s | Better almost every time, more open and clear, guitars better; a little more voice left. Now CUDA's default (D178) |
| Lookahead of 300 ms against 100 | A bit darker. No flutter was mentioned |
| CUDA against Vulkan | Basically the same |
| Four stems against six, vocals removed | Guitars worse |
| Four stems against six, drums and bass removed | Four much better: six distorts the guitars' mid range |
| Other removed, both models | Keyboards suffer a little, mostly piano; a little hum at most |
| Switching on and off, changing the model | No clicks |
| *Calibrate*, on CUDA and Vulkan | The hop was never called too slow, and the original never came through |

**Not tested**
- 5.1, for stem removal and for auto gain by role. The user decided to leave it: it is unusual for music, the main use.
- *Calibrate* for five minutes in one go: by the log, the music went on for 20 s after it on CUDA and for almost two minutes on Vulkan.

**Found and changed:** "too slow" appeared twice within the first 100 passes, where one slow pass was enough. It now takes a second (D179). Not yet heard or seen again on a desktop in use.
