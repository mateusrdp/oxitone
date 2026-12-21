//! The core's `Dynamics` stage as the compressor uses it: the acceptance
//! criteria of M14.

use oxitone_dsp::dynamics::{
    Curve, CurveKind, DetectorMode, Dynamics, DynamicsParams, fastmath::db_to_gain,
};

const FS: f32 = 48_000.0;

fn db(x: f32) -> f32 {
    20.0 * x.abs().log10()
}

fn params(threshold_db: f32, ratio: f32, knee_db: f32) -> DynamicsParams {
    DynamicsParams {
        curve: Curve {
            kind: CurveKind::Compress,
            threshold_db,
            ratio,
            knee_db,
            range_db: 120.0,
        },
        attack_s: 0.01,
        release_s: 0.2,
        ..DynamicsParams::UNITY
    }
}

fn run(dynamics: &mut Dynamics, data: &mut [Vec<f32>]) {
    let mut slices: Vec<&mut [f32]> = data.iter_mut().map(|d| d.as_mut_slice()).collect();
    dynamics.process(&mut slices);
}

/// A square wave at `level_db`: its magnitude and mean square are both the
/// level, so neither detector ripples.
fn square(level_db: f32, frames: usize) -> Vec<f32> {
    let amplitude = db_to_gain(level_db);
    (0..frames)
        .map(|i| {
            if (i / 24) % 2 == 0 {
                amplitude
            } else {
                -amplitude
            }
        })
        .collect()
}

#[test]
fn the_static_curve_matches_theory_for_both_detectors() {
    for detector in [DetectorMode::Peak, DetectorMode::Rms] {
        for knee in [0.0, 8.0] {
            let p = DynamicsParams {
                detector,
                ..params(-26.0, 3.0, knee)
            };
            for level in (-60..=0).step_by(2) {
                let level = level as f32;
                let mut d = Dynamics::new(FS, &[true], 0, p);
                let mut data = vec![square(level, FS as usize)];
                run(&mut d, &mut data);
                let measured = db(*data[0].last().unwrap()) - level;
                let expected = p.curve.gain_db(level);
                assert!(
                    (measured - expected).abs() < 0.1,
                    "{detector:?}, knee {knee}, {level} dB: {measured} against {expected}"
                );
            }
        }
    }
}

/// Seconds until the gain of `output / input` has covered 63.2 % of the way
/// from its first value to `goal_db`.
fn time_constant(output: &[f32], input: &[f32], goal_db: f32) -> f32 {
    let gain = |i: usize| db(output[i]) - db(input[i]);
    let from = gain(0);
    let mark = from + (goal_db - from) * (1.0 - (-1.0f32).exp());
    let n = (0..output.len())
        .find(|&i| (gain(i) - mark) * (goal_db - from) >= 0.0)
        .expect("the gain reaches the mark");
    n as f32 / FS
}

#[test]
fn attack_and_release_are_within_5_percent_on_tone_bursts() {
    for (attack_s, release_s) in [(0.005, 0.05), (0.01, 0.2), (0.05, 0.5)] {
        let p = DynamicsParams {
            attack_s,
            release_s,
            ..params(-30.0, 4.0, 0.0)
        };
        let mut d = Dynamics::new(FS, &[true], 0, p);
        let (quiet, loud) = (-40.0, -10.0);
        let mut settle = vec![square(quiet, 4800)];
        run(&mut d, &mut settle);

        let burst = square(loud, 4 * FS as usize);
        let mut data = vec![burst.clone()];
        run(&mut d, &mut data);
        let full = p.curve.gain_db(loud);
        let attack = time_constant(&data[0], &burst, full);
        assert!((attack / attack_s - 1.0).abs() < 0.05, "attack {attack}");

        let tail = square(quiet, 2 * FS as usize);
        let mut data = vec![tail.clone()];
        run(&mut d, &mut data);
        let release = time_constant(&data[0], &tail, 0.0);
        assert!(
            (release / release_s - 1.0).abs() < 0.05,
            "release {release}"
        );
    }
}

#[test]
fn a_reference_level_moves_the_curve_with_the_volume() {
    let p = DynamicsParams {
        makeup_db: 5.0,
        ..params(-26.0, 3.0, 8.0)
    };
    let applied = |volume_db: f32| {
        let mut d = Dynamics::new(FS, &[true], 0, p);
        d.set_reference_db(volume_db);
        let level = -12.0 + volume_db;
        let mut data = vec![square(level, FS as usize)];
        run(&mut d, &mut data);
        assert!((d.levels().level_db - -12.0).abs() < 0.01);
        db(*data[0].last().unwrap()) - level
    };
    let full = applied(0.0);
    for volume in [-18.0, -36.0, 6.0] {
        assert!((applied(volume) - full).abs() < 0.1, "at {volume} dB");
    }
}

/// The gain reaches the members of the table only, and the detector hears
/// only those it was given.
#[test]
fn a_group_serves_its_members_of_a_larger_table() {
    let p = params(-30.0, 4.0, 0.0);
    // Channels 1 and 3 form the group; 3 is its LFE.
    let mut d = Dynamics::for_group(FS, 4, &[1, 3], &[1], 0, p);
    let quiet = square(-40.0, 4800);
    let loud = square(-6.0, 4800);
    let mut data = vec![loud.clone(), quiet.clone(), loud.clone(), loud.clone()];
    run(&mut d, &mut data);
    assert_eq!(data[0], loud);
    assert_eq!(data[2], loud);
    // Unity gain from the fast exponential is exact only to the last bit.
    let close = |a: &[f32], b: &[f32]| a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-6);
    assert!(close(&data[1], &quiet), "the LFE is not heard");
    assert!(close(&data[3], &loud));

    let mut data = vec![quiet.clone(), loud.clone(), quiet.clone(), quiet.clone()];
    run(&mut d, &mut data);
    assert!(data[1][4799].abs() < loud[4799].abs() / 4.0);
    assert!(data[3][4799].abs() < quiet[4799].abs() / 4.0, "same gain");
}

#[test]
fn switching_on_does_not_get_ahead_of_the_reduction() {
    for detector in [DetectorMode::Peak, DetectorMode::Rms] {
        let p = DynamicsParams {
            detector,
            makeup_db: 11.2,
            ..params(-32.0, 5.0, 10.0)
        };
        let mut d = Dynamics::new(FS, &[true], 0, DynamicsParams::UNITY);
        let input = square(-6.0, FS as usize);
        d.set_params(p);
        let mut data = vec![input.clone()];
        run(&mut d, &mut data);
        let settled = data[0].last().unwrap().abs();
        let loudest = data[0].iter().fold(0.0f32, |m, s| m.max(s.abs()));
        // Before the reduction has taken hold the input itself passes.
        let allowed = settled.max(input[0].abs()) * db_to_gain(1.0);
        assert!(loudest <= allowed, "{detector:?}: {loudest} over {allowed}");
    }
}

#[test]
fn a_resting_unity_group_leaves_the_audio_bit_identical() {
    let mut d = Dynamics::new(FS, &[true], 0, DynamicsParams::UNITY);
    let input = square(-6.0, 4800);
    let mut data = vec![input.clone()];
    run(&mut d, &mut data);
    assert_eq!(data[0], input);
    assert_eq!(d.levels().gain_db, 0.0);
}

#[test]
fn a_non_finite_sample_does_not_stick_in_the_detector() {
    let p = DynamicsParams {
        detector: DetectorMode::Rms,
        sidechain_hz: Some(80.0),
        ..params(-30.0, 4.0, 0.0)
    };
    for bad in [f32::INFINITY, f32::NAN] {
        let mut d = Dynamics::new(FS, &[true], 0, p);
        run(&mut d, &mut [vec![bad; 256]]);
        let tone = square(-6.0, FS as usize);
        run(&mut d, &mut [tone]);
        assert!(d.levels().reduction_db < -12.0, "after {bad}");
    }
}

#[test]
fn a_replaced_group_hands_its_gain_on() {
    let p = params(-30.0, 4.0, 0.0);
    let mut old = vec![Dynamics::new(FS, &[true], 0, p)];
    run(&mut old[0], &mut [square(-6.0, FS as usize)]);
    let mut next = Dynamics::new(FS, &[true], 0, p);
    next.inherit(&old);
    let input = square(-6.0, 64);
    let mut data = vec![input.clone()];
    run(&mut next, &mut data);
    let gain = db(data[0][0]) - db(input[0]);
    assert!((gain - p.curve.gain_db(-6.0)).abs() < 0.01, "{gain}");
}
