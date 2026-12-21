//! The dynamics core: static curve, time constants, linking, lookahead and
//! parameter changes, measured through the engine.

use oxitone_dsp::dynamics::{
    Curve, CurveKind, DetectorMode, Dynamics, DynamicsParams, fastmath::db_to_gain,
};

const FS: f32 = 48_000.0;

fn db(x: f32) -> f32 {
    20.0 * x.abs().log10()
}

fn compressor(threshold_db: f32, ratio: f32, knee_db: f32) -> DynamicsParams {
    DynamicsParams {
        curve: Curve {
            kind: CurveKind::Compress,
            threshold_db,
            ratio,
            knee_db,
            range_db: 120.0,
        },
        ..DynamicsParams::UNITY
    }
}

fn run(dynamics: &mut Dynamics, data: &mut [Vec<f32>]) {
    let mut slices: Vec<&mut [f32]> = data.iter_mut().map(|d| d.as_mut_slice()).collect();
    dynamics.process(&mut slices);
}

fn group(detect: &[bool], params: DynamicsParams) -> Dynamics {
    Dynamics::new(FS, detect, 480, params)
}

/// Constant-level input: the peak detector sees a steady level, so the
/// output shows the static curve without ripple.
#[test]
fn static_curve_of_the_peak_detector_matches_the_gain_computer() {
    for knee in [0.0, 12.0] {
        let params = compressor(-24.0, 4.0, knee);
        for level_db in (-60..=0).step_by(3) {
            let level_db = level_db as f32;
            let mut d = group(&[true, true], params);
            let amplitude = db_to_gain(level_db);
            let mut data = vec![vec![amplitude; 2048]; 2];
            run(&mut d, &mut data);
            let measured = db(*data[0].last().unwrap()) - level_db;
            let expected = params.curve.gain_db(level_db);
            assert!(
                (measured - expected).abs() < 0.01,
                "knee {knee}, {level_db} dB: {measured} against {expected}"
            );
        }
    }
}

#[test]
fn rms_detector_reads_a_sine_3_db_below_its_peak() {
    let params = DynamicsParams {
        detector: DetectorMode::Rms,
        rms_window_s: 0.05,
        ..compressor(-30.0, 4.0, 0.0)
    };
    let mut d = group(&[true], params);
    let amplitude = db_to_gain(-6.0);
    let mut data = vec![
        (0..48_000)
            .map(|i| amplitude * (std::f32::consts::TAU * 1000.0 * i as f32 / FS).sin())
            .collect::<Vec<_>>(),
    ];
    run(&mut d, &mut data);
    // The sine's RMS is 3.01 dB under its peak.
    let expected = params.curve.gain_db(-6.0 - 3.01);
    assert!(
        (d.gain_db() - expected).abs() < 0.05,
        "{} against {expected}",
        d.gain_db()
    );
}

/// Samples until the gain reduction has covered 1 − 1/e of its way.
fn settling_time(d: &mut Dynamics, level_db: f32, from: f32, to: f32) -> f32 {
    let goal = from + (to - from) * (1.0 - (-1.0f32).exp());
    let amplitude = db_to_gain(level_db);
    let mut n = 0;
    loop {
        let mut one = vec![vec![amplitude]];
        run(d, &mut one);
        n += 1;
        if (d.gain_db() - goal).signum() != (from - goal).signum() {
            return n as f32 / FS;
        }
        assert!(n < 480_000, "never reached");
    }
}

#[test]
fn attack_and_release_time_constants_are_within_five_percent() {
    let params = DynamicsParams {
        attack_s: 0.008,
        release_s: 0.150,
        ..compressor(-30.0, 4.0, 0.0)
    };
    let mut d = group(&[true], params);
    // A step from silence to −10 dBFS needs 15 dB of reduction.
    let target = params.curve.gain_db(-10.0);
    assert!((target + 15.0).abs() < 1e-4);
    let attack = settling_time(&mut d, -10.0, 0.0, target);
    assert!((attack / 0.008 - 1.0).abs() < 0.05, "attack {attack}");
    // Settle, then drop below the threshold.
    let mut settle = vec![vec![db_to_gain(-10.0); 48_000]];
    run(&mut d, &mut settle);
    let release = settling_time(&mut d, -60.0, target, 0.0);
    assert!((release / 0.150 - 1.0).abs() < 0.05, "release {release}");
}

#[test]
fn a_gate_attacks_when_it_opens_and_releases_when_it_closes() {
    let gate = DynamicsParams {
        curve: Curve {
            kind: CurveKind::Expand,
            threshold_db: -40.0,
            ratio: 1000.0,
            knee_db: 0.0,
            range_db: 30.0,
        },
        attack_s: 0.002,
        release_s: 0.100,
        ..DynamicsParams::UNITY
    };
    let mut d = group(&[true], gate);
    // Closed on silence.
    let mut quiet = vec![vec![db_to_gain(-70.0); 48_000]];
    run(&mut d, &mut quiet);
    assert!((d.gain_db() + 30.0).abs() < 0.01);
    let open = settling_time(&mut d, -20.0, -30.0, 0.0);
    assert!((open / 0.002 - 1.0).abs() < 0.05, "attack {open}");
    let mut loud = vec![vec![db_to_gain(-20.0); 48_000]];
    run(&mut d, &mut loud);
    let close = settling_time(&mut d, -70.0, 0.0, -30.0);
    assert!((close / 0.100 - 1.0).abs() < 0.05, "release {close}");
}

#[test]
fn every_channel_of_a_group_of_any_size_gets_the_gain_of_the_loudest() {
    let params = compressor(-24.0, 4.0, 6.0);
    let mut reference = group(&[true], params);
    let mut single = vec![vec![db_to_gain(-6.0); 1000]];
    run(&mut reference, &mut single);
    let expected = reference.gain_db();
    assert!(expected < -5.0);

    for channels in [1usize, 2, 3, 6, 8, 32, 64] {
        let mut d = group(&vec![true; channels], params);
        // Channel 0 is the loudest; the others are quieter by their index.
        let mut data: Vec<Vec<f32>> = (0..channels)
            .map(|c| {
                vec![
                    db_to_gain(-6.0 - c as f32 * 0.5).copysign(if c % 2 == 0 { 1.0 } else { -1.0 });
                    1000
                ]
            })
            .collect();
        let input = data.clone();
        run(&mut d, &mut data);
        assert!((d.gain_db() - expected).abs() < 1e-4, "{channels} channels");
        let gain = db_to_gain(expected);
        for (out, input) in data.iter().zip(&input) {
            let ratio = out[999] / input[999];
            assert!(
                (ratio - gain).abs() < 2e-4,
                "{channels} channels: {ratio} vs {gain}"
            );
        }
    }
}

#[test]
fn a_channel_left_out_of_detection_gets_the_gain_but_does_not_cause_it() {
    let params = compressor(-24.0, 4.0, 0.0);
    // 5.1: FL FR FC LFE RL RR. The LFE is loud, the rest are quiet.
    let detect = [true, true, true, false, true, true];
    let signal = |lfe: f32, rest: f32| -> Vec<Vec<f32>> {
        (0..6)
            .map(|c| vec![if c == 3 { lfe } else { rest }; 1000])
            .collect()
    };
    let mut d = group(&detect, params);
    let mut data = signal(db_to_gain(-3.0), db_to_gain(-40.0));
    run(&mut d, &mut data);
    assert!(d.gain_db().abs() < 1e-3, "the loud LFE did not trigger it");
    assert!((data[3][999] - db_to_gain(-3.0)).abs() < 1e-4);

    // A loud front channel does: the LFE gets the same reduction.
    let mut d = group(&detect, params);
    let mut data = signal(db_to_gain(-3.0), db_to_gain(-40.0));
    data[0].fill(db_to_gain(-4.0));
    run(&mut d, &mut data);
    let gain = db_to_gain(params.curve.gain_db(-4.0));
    assert!(d.gain_db() < -10.0);
    assert!((data[3][999] / db_to_gain(-3.0) - gain).abs() < 2e-4);

    // A group with only an LFE has nothing else to detect on.
    let mut d = group(&[false], params);
    let mut data = vec![vec![db_to_gain(-4.0); 1000]];
    run(&mut d, &mut data);
    assert!(d.gain_db() < -10.0);
}

#[test]
fn engine_matches_a_per_sample_reference() {
    let params = DynamicsParams {
        attack_s: 0.003,
        release_s: 0.040,
        ..compressor(-18.0, 3.0, 8.0)
    };
    let mut d = group(&[true, true], params);
    let mut state = 12_345u32;
    let mut noise = || {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (state >> 8) as f32 / (1 << 24) as f32 * 2.0 - 1.0
    };
    let input: Vec<Vec<f32>> = (0..2)
        .map(|c| {
            (0..20_000)
                .map(|i| {
                    let burst = if (i / 3000) % 2 == 0 { 0.8 } else { 0.05 };
                    burst * noise() * if c == 0 { 1.0 } else { 0.5 }
                })
                .collect()
        })
        .collect();
    let mut data = input.clone();
    // Odd block sizes exercise the block boundaries.
    let mut start = 0;
    for len in [1usize, 127, 128, 129, 1000, 3333, 5000, 20_000] {
        let end = (start + len).min(20_000);
        if start >= end {
            break;
        }
        let mut slices: Vec<&mut [f32]> = data.iter_mut().map(|c| &mut c[start..end]).collect();
        d.process(&mut slices);
        start = end;
    }

    // The same thing in f64, straight from the definitions.
    let (a, r) = (
        (-1.0f64 / (0.003 * f64::from(FS))).exp(),
        (-1.0f64 / (0.040 * f64::from(FS))).exp(),
    );
    let mut gr = 0.0f64;
    let mut worst = 0.0f64;
    for i in 0..20_000 {
        let level = f64::from(input[0][i].abs().max(input[1][i].abs()));
        let level_db = 20.0 * level.max(1e-9).log10();
        let target = f64::from(params.curve.gain_db(level_db as f32));
        let c = if target < gr { a } else { r };
        gr = target + c * (gr - target);
        let expected = f64::from(input[0][i]) * 10f64.powf(gr / 20.0);
        worst = worst.max((f64::from(data[0][i]) - expected).abs());
    }
    assert!(worst < 2e-4, "largest sample difference {worst}");
}

#[test]
fn lookahead_delays_the_audio_and_the_limit_holds_from_the_first_peak() {
    let lookahead = 96;
    let params = DynamicsParams {
        lookahead,
        curve: Curve {
            kind: CurveKind::Compress,
            threshold_db: -6.0,
            ratio: f32::INFINITY,
            knee_db: 0.0,
            range_db: 120.0,
        },
        ..DynamicsParams::UNITY
    };
    let ceiling = db_to_gain(-6.0);
    let mut d = group(&[true, true], params);
    assert_eq!(d.latency(), lookahead);

    let mut state = 99u32;
    let mut data: Vec<Vec<f32>> = (0..2)
        .map(|_| {
            (0..30_000)
                .map(|i| {
                    state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    let r = (state >> 8) as f32 / (1 << 24) as f32 * 2.0 - 1.0;
                    // Quiet passages with full-scale bursts and single clicks.
                    let loud = (i / 700) % 5 == 0 || i % 4999 == 0;
                    if loud { r.signum() } else { 0.05 * r }
                })
                .collect()
        })
        .collect();
    let input = data.clone();
    run(&mut d, &mut data);
    let peak = data.iter().flatten().fold(0.0f32, |m, s| m.max(s.abs()));
    assert!(
        peak <= ceiling * 1.001,
        "peak {peak} over the ceiling {ceiling}"
    );
    // And it did limit: the bursts came down to the ceiling.
    assert!(peak > ceiling * 0.98);
    // Quiet passages are untouched, delayed by the lookahead.
    // Inside a quiet stretch, well after the first burst.
    let quiet = 1500;
    assert!(
        (data[0][quiet + lookahead] - input[0][quiet]).abs() < 1e-6,
        "{} vs {}",
        data[0][quiet + lookahead],
        input[0][quiet]
    );
}

#[test]
fn a_parameter_change_keeps_the_envelope_and_does_not_jump() {
    let before = DynamicsParams {
        attack_s: 0.005,
        release_s: 0.2,
        sidechain_hz: Some(80.0),
        ..compressor(-30.0, 4.0, 0.0)
    };
    let mut d = group(&[true, true], before);
    let amplitude = db_to_gain(-10.0);
    let tone = |n: usize, offset: usize| -> Vec<f32> {
        (0..n)
            .map(|i| amplitude * (std::f32::consts::TAU * 440.0 * (i + offset) as f32 / FS).sin())
            .collect()
    };
    let mut data = vec![tone(24_000, 0); 2];
    run(&mut d, &mut data);
    let gain_before = d.gain_db();
    assert!(gain_before < -5.0);

    // Different threshold, ratio, knee, times, sidechain, make-up.
    let after = DynamicsParams {
        attack_s: 0.020,
        release_s: 0.5,
        sidechain_hz: Some(200.0),
        makeup_db: 3.0,
        ..compressor(-24.0, 6.0, 6.0)
    };
    d.set_params(after);
    assert_eq!(d.gain_db(), gain_before, "the envelope is untouched");

    let mut data = vec![tone(4800, 24_000); 2];
    let reference = data[0].clone();
    run(&mut d, &mut data);
    // The output follows from the gain: no sample-to-sample step beyond
    // what the sine itself and the smoothing allow.
    let ratio: Vec<f32> = data[0]
        .iter()
        .zip(&reference)
        .filter(|(_, r)| r.abs() > 0.1)
        .map(|(o, r)| o / r)
        .collect();
    let largest_jump = ratio
        .windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0, f32::max);
    assert!(largest_jump < 0.01, "gain jumped by {largest_jump}");
}

#[test]
fn make_up_gain_ramps_instead_of_stepping() {
    let mut d = group(&[true], DynamicsParams::UNITY);
    let mut data = vec![vec![0.1f32; 4800]];
    run(&mut d, &mut data);
    d.set_params(DynamicsParams {
        makeup_db: 12.0,
        ..DynamicsParams::UNITY
    });
    let mut data = vec![vec![0.1f32; 4800]];
    run(&mut d, &mut data);
    let steps = data[0]
        .windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0, f32::max);
    assert!(steps < 0.002, "stepped by {steps}");
    assert!(
        (data[0][4799] - 0.1 * db_to_gain(12.0)).abs() < 1e-4,
        "reaches the target"
    );
}

#[test]
fn the_sidechain_high_pass_ignores_low_frequencies() {
    let params = compressor(-30.0, 4.0, 0.0);
    let bass: Vec<f32> = (0..48_000)
        .map(|i| db_to_gain(-10.0) * (std::f32::consts::TAU * 30.0 * i as f32 / FS).sin())
        .collect();
    let reduction = |sidechain_hz| {
        let mut d = group(
            &[true],
            DynamicsParams {
                sidechain_hz,
                // The ballistics hold the reduction between the sine's
                // peaks.
                release_s: 0.5,
                ..params
            },
        );
        let mut data = vec![bass.clone()];
        run(&mut d, &mut data);
        d.gain_db()
    };
    let open = reduction(None);
    let filtered = reduction(Some(150.0));
    assert!(open < -10.0, "{open}");
    // 30 Hz is 2.3 octaves under 150 Hz: about 28 dB less in the detector.
    assert!(filtered > open + 8.0, "{filtered} vs {open}");
}

/// The f32 stall of D89: smoothing the gain itself stops short of a target
/// away from 0 dB, by about 0.05 dB at a release of 1 s.
#[test]
fn a_long_release_reaches_its_target() {
    let limiter = Curve {
        kind: CurveKind::Compress,
        threshold_db: -40.0,
        ratio: f32::INFINITY,
        knee_db: 0.0,
        range_db: 120.0,
    };
    let params = DynamicsParams {
        curve: limiter,
        release_s: 1.0,
        ..DynamicsParams::UNITY
    };
    let mut d = group(&[true], params);
    run(&mut d, &mut [vec![1.0; 4800]]);
    // The level falls by 20 dB, so the gain releases from −40 to −20 dB.
    run(&mut d, &mut [vec![0.1; 30 * FS as usize]]);
    assert!((d.gain_db() + 20.0).abs() < 1e-3, "{}", d.gain_db());
}
