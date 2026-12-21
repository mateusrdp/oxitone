//! The noise gate: thresholds, hysteresis, times, range, sidechain, linking
//! and chatter, measured through the engine.

use std::f32::consts::TAU;

use oxitone_dsp::dynamics::detector::{self, HighPass, HighPassState};
use oxitone_dsp::dynamics::fastmath::db_to_gain;
use oxitone_dsp::dynamics::{Gate, GateParams};

const FS: f32 = 48_000.0;

fn params() -> GateParams {
    GateParams {
        enabled: true,
        open_db: -40.0,
        close_db: -46.0,
        attack_s: 0.002,
        hold_s: 0.05,
        release_s: 0.05,
        range_db: 40.0,
        sidechain_hz: 80.0,
    }
}

fn mono(params: GateParams) -> Gate {
    Gate::new(FS, 1, &[0], &[], params)
}

/// `seconds` of a sine at `level_db` (peak, dBFS), continuing from `*phase`.
fn sine(freq: f32, level_db: f32, seconds: f32, phase: &mut f32) -> Vec<f32> {
    let amplitude = db_to_gain(level_db);
    (0..(seconds * FS) as usize)
        .map(|_| {
            let x = amplitude * phase.sin();
            *phase = (*phase + TAU * freq / FS) % TAU;
            x
        })
        .collect()
}

fn run(gate: &mut Gate, input: &mut [f32]) {
    gate.process(&mut [input]);
}

/// The gain after each sample, from feeding the gate one frame at a time.
fn trace(gate: &mut Gate, input: &[f32]) -> Vec<f32> {
    input
        .iter()
        .map(|&x| {
            gate.process(&mut [&mut [x][..]]);
            gate.gain_db()
        })
        .collect()
}

/// A gate that has settled shut on silence.
fn closed(params: GateParams) -> Gate {
    let mut gate = mono(params);
    run(&mut gate, &mut vec![0.0; (FS * 1.0) as usize]);
    assert_eq!(gate.gain_db(), -params.range_db);
    gate
}

/// A gate that has settled open on a loud tone.
fn open(params: GateParams) -> Gate {
    let mut gate = mono(params);
    run(&mut gate, &mut sine(1013.0, -10.0, 0.5, &mut 0.0));
    assert_eq!(gate.gain_db(), 0.0);
    gate
}

/// Runs a tone that fades in over 50 ms (a tone that starts at full level
/// excites the sidechain filter, whose first peaks exceed the tone's), then
/// holds for `seconds`, and returns the gain.
fn gain_after(gate: &mut Gate, freq: f32, level_db: f32, seconds: f32) -> f32 {
    let mut tone = sine(freq, level_db, seconds + 0.05, &mut 0.0);
    let fade = (0.05 * FS) as usize;
    for (i, x) in tone[..fade].iter_mut().enumerate() {
        let t = i as f32 / fade as f32;
        *x *= 0.5 * (1.0 - (std::f32::consts::PI * t).cos());
    }
    run(gate, &mut tone);
    gate.gain_db()
}

#[test]
fn a_closed_gate_opens_at_the_threshold_within_half_a_decibel() {
    for threshold in [-60.0, -40.0, -25.0, -12.0] {
        let p = GateParams {
            open_db: threshold,
            close_db: threshold - 6.0,
            ..params()
        };
        let below = gain_after(&mut closed(p), 1013.0, threshold - 0.5, 0.5);
        assert_eq!(below, -40.0, "threshold {threshold}: opened 0.5 dB early");
        let above = gain_after(&mut closed(p), 1013.0, threshold + 0.5, 0.5);
        assert_eq!(above, 0.0, "threshold {threshold}: still shut 0.5 dB over");
    }
}

#[test]
fn an_open_gate_closes_below_the_close_threshold_within_half_a_decibel() {
    for (threshold, hysteresis) in [(-40.0, 6.0), (-30.0, 12.0), (-20.0, 3.0)] {
        let p = GateParams {
            open_db: threshold,
            close_db: threshold - hysteresis,
            ..params()
        };
        let close = threshold - hysteresis;
        let held = gain_after(&mut open(p), 1013.0, close + 0.5, 1.0);
        assert_eq!(held, 0.0, "{threshold}/{hysteresis}: closed 0.5 dB early");
        let shut = gain_after(&mut open(p), 1013.0, close - 0.5, 1.0);
        assert_eq!(
            shut, -40.0,
            "{threshold}/{hysteresis}: still open 0.5 dB under"
        );
    }
}

#[test]
fn between_the_thresholds_the_gate_keeps_its_state() {
    let p = params();
    let between = -43.0;
    assert_eq!(gain_after(&mut closed(p), 1013.0, between, 1.0), -40.0);
    assert_eq!(gain_after(&mut open(p), 1013.0, between, 1.0), 0.0);
}

#[test]
fn the_close_threshold_never_exceeds_the_open_threshold() {
    let p = GateParams {
        close_db: -20.0,
        ..params()
    };
    // Held to the open level: the tone just under it does not keep it open.
    assert_eq!(gain_after(&mut open(p), 1013.0, -41.0, 1.0), -40.0);
}

/// Index of the last sample the detector sees at or above `level_db`.
fn last_at_or_above(input: &[f32], level_db: f32, sidechain_hz: f32) -> usize {
    let filter = HighPass::design(sidechain_hz, FS);
    let mut state = [HighPassState::default()];
    let mut magnitude = vec![0.0; input.len()];
    detector::linked_magnitude(
        &[&mut input.to_vec()[..]],
        &[0],
        0,
        Some(&filter),
        &mut state,
        &mut magnitude,
    );
    let level = db_to_gain(level_db);
    magnitude.iter().rposition(|&m| m >= level).unwrap()
}

/// Index of the first sample of `gain` below `limit`.
fn first_below(gain: &[f32], limit: f32) -> usize {
    gain.iter().position(|&g| g < limit).unwrap()
}

#[test]
fn hold_is_the_time_from_the_last_sample_over_the_close_level_to_the_fall() {
    for rate_hold in [0.05f32, 0.1, 0.5] {
        let p = GateParams {
            hold_s: rate_hold,
            release_s: 0.005,
            ..params()
        };
        let mut gate = mono(p);
        let mut input = sine(1013.0, -10.0, 0.3, &mut 0.0);
        let tone = input.len();
        input.extend(vec![0.0; (FS * (rate_hold + 0.1)) as usize]);
        let gain = trace(&mut gate, &input);
        let last = last_at_or_above(&input, p.close_db, p.sidechain_hz);
        assert!(last >= tone, "the filter rings past the tone");
        let fall = first_below(&gain, -0.001);
        let measured = (fall - last) as f32 / FS;
        assert!(
            (measured / rate_hold - 1.0).abs() < 0.05,
            "hold {rate_hold}: measured {measured}"
        );
    }
}

/// Samples from the first change of the gain to 63.2 % of the way.
fn time_constant(gain: &[f32], from: f32, to: f32, rate: f32) -> f32 {
    let goal = from + (to - from) * (1.0 - (-1.0f32).exp());
    let start = gain.iter().position(|&g| g != from).unwrap();
    let reached = gain
        .iter()
        .position(|&g| (g - goal).signum() != (from - goal).signum())
        .unwrap();
    (reached - start) as f32 / rate
}

#[test]
fn attack_and_release_time_constants_are_within_five_percent() {
    for rate in [44_100.0f32, 48_000.0, 96_000.0] {
        for (attack, release) in [(0.001f32, 0.02f32), (0.005, 0.15), (0.02, 0.5)] {
            let p = GateParams {
                attack_s: attack,
                release_s: release,
                hold_s: 0.01,
                ..params()
            };
            let at = |n: f32| (n * rate) as usize;
            let tone = |seconds: f32| -> Vec<f32> {
                let a = db_to_gain(-10.0);
                (0..at(seconds))
                    .map(|i| a * (TAU * 1013.0 * i as f32 / rate).sin())
                    .collect()
            };
            let mut gate = Gate::new(rate, 1, &[0], &[], p);
            let silence = vec![0.0; at(2.0)];
            let step = |gate: &mut Gate, input: &[f32]| -> Vec<f32> {
                input
                    .iter()
                    .map(|&x| {
                        gate.process(&mut [&mut [x][..]]);
                        gate.gain_db()
                    })
                    .collect()
            };
            step(&mut gate, &silence);
            let opening = step(&mut gate, &tone(attack * 20.0 + 0.1));
            let measured = time_constant(&opening, -40.0, 0.0, rate);
            assert!(
                (measured / attack - 1.0).abs() < 0.05,
                "{rate} Hz attack {attack}: {measured}"
            );
            step(&mut gate, &tone(1.0));
            let closing = step(&mut gate, &silence);
            let measured = time_constant(&closing, 0.0, -40.0, rate);
            assert!(
                (measured / release - 1.0).abs() < 0.05,
                "{rate} Hz release {release}: {measured}"
            );
        }
    }
}

#[test]
fn a_closed_gate_attenuates_by_its_range_and_zero_range_passes_everything() {
    for range in [6.0, 24.0, 40.0, 80.0] {
        let p = GateParams {
            range_db: range,
            ..params()
        };
        let mut gate = closed(p);
        let mut quiet = sine(1013.0, -70.0, 0.2, &mut 0.0);
        let dry = quiet.clone();
        run(&mut gate, &mut quiet);
        let ratio = quiet.iter().map(|x| x.abs()).fold(0.0, f32::max)
            / dry.iter().map(|x| x.abs()).fold(0.0, f32::max);
        let measured = 20.0 * ratio.log10();
        assert!((measured + range).abs() < 0.1, "range {range}: {measured}");
    }
    let mut none = closed(GateParams {
        range_db: 0.0,
        ..params()
    });
    let mut x = sine(1013.0, -70.0, 0.2, &mut 0.0);
    let dry = x.clone();
    run(&mut none, &mut x);
    assert_eq!(x, dry);
}

#[test]
fn the_sidechain_keeps_rumble_from_opening_the_gate() {
    let tone_db = -40.0 + 6.0;
    // 30 Hz is 17 dB down through an 80 Hz high-pass.
    assert_eq!(gain_after(&mut closed(params()), 30.0, tone_db, 1.0), -40.0);
    let low = GateParams {
        sidechain_hz: 20.0,
        ..params()
    };
    assert_eq!(gain_after(&mut closed(low), 30.0, tone_db, 1.0), 0.0);
}

#[test]
fn the_meter_reads_the_peak_level_the_detector_sees() {
    let mut gate = mono(params());
    let mut phase = 0.0;
    for level in [-50.0, -30.0, -6.0] {
        // The first call after a change carries the sidechain's transient.
        run(&mut gate, &mut sine(1013.0, level, 0.05, &mut phase));
        run(&mut gate, &mut sine(1013.0, level, 0.2, &mut phase));
        assert!(
            (gate.level_db() - level).abs() < 0.1,
            "{level}: {}",
            gate.level_db()
        );
    }
}

#[test]
fn the_group_opens_as_one_and_the_lfe_does_not_open_it() {
    // Channels 0 and 1 are the front pair, channel 2 an LFE.
    let mut gate = Gate::new(FS, 3, &[0, 1, 2], &[0, 1], params());
    let n = FS as usize;
    let quiet = vec![0.0; n];
    let loud = sine(1013.0, -10.0, 1.0, &mut 0.0);
    let (mut a, mut b, mut c) = (quiet.clone(), quiet.clone(), loud.clone());
    gate.process(&mut [&mut a, &mut b, &mut c]);
    assert_eq!(gate.gain_db(), -40.0, "the LFE alone opened the gate");
    // One loud front channel opens it for all three.
    let (mut a, mut b, mut c) = (quiet.clone(), loud.clone(), loud.clone());
    gate.process(&mut [&mut a, &mut b, &mut c]);
    assert_eq!(gate.gain_db(), 0.0);
    let last = n - 1;
    assert_eq!(c[last], loud[last], "the LFE passes at unity once open");
}

#[test]
fn separate_gates_work_on_their_own_channels() {
    let mut left = Gate::new(FS, 2, &[0], &[], params());
    let mut right = Gate::new(FS, 2, &[1], &[], params());
    let loud = sine(1013.0, -10.0, 1.0, &mut 0.0);
    let silence = vec![0.0; loud.len()];
    let mut a = loud.clone();
    let mut b = silence.clone();
    for gate in [&mut left, &mut right] {
        gate.process(&mut [&mut a, &mut b]);
    }
    assert_eq!(left.gain_db(), 0.0);
    assert_eq!(right.gain_db(), -40.0);
}

/// Deterministic noise in [−1, 1].
struct Noise(u32);

impl Noise {
    fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0 as f32 / u32::MAX as f32 * 2.0 - 1.0
    }
}

/// Words of a voice-like signal (a 140 Hz buzz with harmonics and noise,
/// at 4 Hz syllable rate with deep dips) separated by room noise.
fn clip(words: usize, floor_db: f32) -> (Vec<f32>, usize) {
    let mut noise = Noise(0x1234_5678);
    let (floor, voice) = (db_to_gain(floor_db), db_to_gain(-12.0));
    let mut out = Vec::new();
    let mut phase = 0.0f32;
    for _ in 0..words {
        let gap = (0.7 * FS) as usize;
        let word = (0.6 * FS) as usize;
        for _ in 0..gap {
            out.push(floor * noise.next());
        }
        for i in 0..word {
            let t = i as f32 / FS;
            let syllables = 0.5 * (1.0 + (TAU * 4.0 * t).cos());
            phase = (phase + TAU * 140.0 / FS) % TAU;
            let buzz = phase.sin() + 0.5 * (2.0 * phase).sin() + 0.25 * (3.0 * phase).sin();
            out.push(voice * syllables * (0.6 * buzz + 0.4 * noise.next()) + floor * noise.next());
        }
    }
    out.extend(std::iter::repeat_n(0.0, (0.7 * FS) as usize));
    (out, words)
}

/// Number of times the gain crosses half its range, and the shortest
/// distance between two crossings in seconds.
fn transitions(gain: &[f32], range: f32) -> (usize, f32) {
    let mut open = gain[0] > -range / 2.0;
    let (mut count, mut last, mut shortest) = (0, 0, f32::MAX);
    for (i, &g) in gain.iter().enumerate() {
        if (g > -range / 2.0) != open {
            open = !open;
            count += 1;
            if count > 1 {
                shortest = shortest.min((i - last) as f32 / FS);
            }
            last = i;
        }
    }
    (count, shortest)
}

#[test]
fn a_clip_of_words_over_room_noise_changes_state_once_per_word() {
    let (input, words) = clip(6, -58.0);
    let p = GateParams {
        open_db: -36.0,
        close_db: -42.0,
        hold_s: 0.1,
        release_s: 0.1,
        ..params()
    };
    let mut gate = Gate::new(FS, 1, &[0], &[], p);
    let gain = trace(&mut gate, &input);
    // It starts open and closes on the first gap, so the first closing is
    // not a word: it opens and closes once per word after that.
    let (count, shortest) = transitions(&gain, p.range_db);
    assert_eq!(count, 1 + 2 * words, "transitions");
    assert!(shortest > p.hold_s, "closed again after only {shortest} s");
}

#[test]
fn without_hold_or_hysteresis_the_same_clip_chatters() {
    let (input, words) = clip(6, -58.0);
    let p = GateParams {
        open_db: -36.0,
        close_db: -36.0,
        hold_s: 0.0,
        release_s: 0.005,
        attack_s: 0.0005,
        ..params()
    };
    let mut gate = Gate::new(FS, 1, &[0], &[], p);
    let gain = trace(&mut gate, &input);
    let (count, _) = transitions(&gain, p.range_db);
    assert!(count > 2 * (1 + 2 * words), "only {count} transitions");
}

#[test]
fn a_disabled_gate_is_the_identity_and_ramps_open_first() {
    let p = params();
    let mut gate = closed(p);
    let mut off = GateParams {
        enabled: false,
        ..p
    };
    // Disabled while shut: the signal returns over the attack, no step.
    gate.set_params(off);
    let mut x = sine(1013.0, -10.0, 0.1, &mut 0.0);
    let dry = x.clone();
    run(&mut gate, &mut x);
    let slope = db_to_gain(-10.0) * TAU * 1013.0 / FS;
    let step = x
        .windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0, f32::max);
    assert!(step < 1.15 * slope, "step {step} against slope {slope}");
    assert_eq!(gate.gain_db(), 0.0);
    assert!(gate.is_idle());
    // Idle, it leaves the buffer as it is.
    let mut again = dry.clone();
    run(&mut gate, &mut again);
    assert_eq!(again, dry);
    // Enabled again it starts open, so the first word is not cut.
    off.enabled = true;
    gate.set_params(off);
    let mut word = sine(1013.0, -10.0, 0.01, &mut 0.0);
    let dry = word.clone();
    run(&mut gate, &mut word);
    assert_eq!(word, dry);
}

#[test]
fn new_settings_keep_the_state() {
    let mut gate = open(params());
    gate.set_params(GateParams {
        open_db: -30.0,
        close_db: -36.0,
        release_s: 0.2,
        range_db: 60.0,
        sidechain_hz: 120.0,
        ..params()
    });
    assert_eq!(gate.gain_db(), 0.0, "no reset");
    // Over the new close level the gate stays open.
    assert_eq!(gain_after(&mut gate, 1013.0, -30.0, 0.5), 0.0);
}

#[test]
fn a_regrouped_gate_takes_the_gain_of_the_gate_it_replaces() {
    let mut old = vec![Gate::new(FS, 2, &[0, 1], &[], params())];
    let (mut a, mut b) = (vec![0.0; 48_000], vec![0.0; 48_000]);
    old[0].process(&mut [&mut a, &mut b]);
    assert_eq!(old[0].gain_db(), -40.0);
    let mut split = Gate::new(FS, 2, &[1], &[], params());
    split.inherit(&old);
    assert_eq!(split.gain_db(), -40.0);
    let mut unrelated = Gate::new(FS, 3, &[2], &[], params());
    unrelated.inherit(&old);
    assert_eq!(unrelated.gain_db(), 0.0);
}

#[test]
fn a_replacement_gate_carries_on_exactly_where_the_old_one_was() {
    let input = clip(2, -58.0).0;
    let (head, tail) = input.split_at(60_000);
    let mut old = vec![Gate::new(FS, 1, &[0], &[], params())];
    let mut reference = mono(params());
    trace(&mut old[0], head);
    trace(&mut reference, head);
    let mut next = Gate::new(FS, 1, &[0], &[], params());
    next.inherit(&old);
    assert_eq!(trace(&mut next, tail), trace(&mut reference, tail));
}
