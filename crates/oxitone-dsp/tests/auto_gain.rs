//! The auto gain engine against its specification, judged by the `ebur128`
//! crate's own meters.

use ebur128::{Channel, EbuR128, Mode};
use oxitone_dsp::auto_gain::{AutoGain, AutoGainLevels, AutoGainParams, MAX_CUT_DB, Weight};
use oxitone_dsp::noise::PinkNoise;

const FS: f64 = 48_000.0;
const BLOCK: usize = 1024;
const STEREO: [Weight; 2] = [Weight::Unit; 2];

fn params(target_lufs: f32) -> AutoGainParams {
    AutoGainParams {
        enabled: true,
        target_lufs,
        max_boost_db: 30.0,
        rate_db_per_s: 3.0,
    }
}

fn stereo(params: AutoGainParams) -> AutoGain {
    AutoGain::new(FS, &STEREO, [(&[0, 1][..], params)])
}

/// Short-term loudness of the last 3 s of `channels`.
fn short_term(channels: &[Vec<f32>]) -> f64 {
    let mut meter = EbuR128::new(channels.len() as u32, FS as u32, Mode::S).unwrap();
    for i in 0..channels.len() {
        meter.set_channel(i as u32, Channel::Left).unwrap();
    }
    let planes: Vec<&[f32]> = channels.iter().map(Vec::as_slice).collect();
    meter.add_frames_planar_f32(&planes).unwrap();
    meter.loudness_shortterm().unwrap()
}

/// `seconds` of independent pink noise on each channel at `lufs` together.
fn pink(channels: usize, seconds: f64, lufs: f64) -> Vec<Vec<f32>> {
    let frames = (FS * seconds) as usize;
    let mut out: Vec<Vec<f32>> = (0..channels)
        .map(|c| {
            let mut data = vec![0.0; frames];
            PinkNoise::new(c as u64 + 1).fill(&mut data, -20.0);
            data
        })
        .collect();
    let gain = 10f64.powf((lufs - short_term(&out)) / 20.0) as f32;
    out.iter_mut().flatten().for_each(|s| *s *= gain);
    out
}

/// Runs `data` through `engine` in quanta, in place.
fn run(engine: &mut AutoGain, data: &mut [Vec<f32>]) {
    let frames = data[0].len();
    for start in (0..frames).step_by(BLOCK) {
        let end = (start + BLOCK).min(frames);
        let mut slices: Vec<&mut [f32]> = data.iter_mut().map(|c| &mut c[start..end]).collect();
        engine.process(&mut slices);
    }
}

fn part(data: &[Vec<f32>], seconds: std::ops::Range<f64>) -> Vec<Vec<f32>> {
    let range = (seconds.start * FS) as usize..(seconds.end * FS) as usize;
    data.iter().map(|c| c[range.clone()].to_vec()).collect()
}

#[test]
fn pink_noise_reaches_each_target_in_the_time_the_speed_allows() {
    for input in [-40.0, -23.0, -10.0] {
        for target in [-23.0, -18.0, -14.0] {
            for speed in [1.0, 3.0, 6.0] {
                let needed = target - input;
                let settled = 3.0 + f64::abs(needed) / speed + 0.5;
                let mut data = pink(2, settled + 3.0, input);
                let mut engine = stereo(AutoGainParams {
                    rate_db_per_s: speed as f32,
                    ..params(target as f32)
                });
                run(&mut engine, &mut data);
                let out = short_term(&part(&data, settled..settled + 3.0));
                assert!(
                    (out - target).abs() <= 0.5,
                    "{input} → {target} at {speed} dB/s gave {out:.2}"
                );
            }
        }
    }
}

#[test]
fn the_gain_keeps_to_its_speed_and_limits() {
    for (input, boost, expected) in [(-40.0, 12.0, 12.0), (0.0, 12.0, -23.0)] {
        let mut engine = stereo(AutoGainParams {
            max_boost_db: boost,
            ..params(-23.0)
        });
        let mut data = pink(2, 12.0, input);
        let mut last = 0.0;
        for start in (0..data[0].len()).step_by(BLOCK) {
            let end = (start + BLOCK).min(data[0].len());
            let mut slices: Vec<&mut [f32]> = data.iter_mut().map(|c| &mut c[start..end]).collect();
            engine.process(&mut slices);
            let gain = engine.levels().gain_db;
            assert!((gain - last).abs() <= 3.0 * BLOCK as f32 / FS as f32 + 1e-5);
            assert!(gain <= boost && gain >= -MAX_CUT_DB);
            last = gain;
        }
        assert!((last - expected).abs() < 0.5, "{last} against {expected}");
    }
}

#[test]
fn silence_and_noise_under_the_threshold_leave_the_gain_where_it_is() {
    let mut engine = stereo(params(-18.0));
    run(&mut engine, &mut pink(2, 10.0, -30.0));
    let settled = engine.levels();
    // Digital silence, then a noise floor, then nearly the threshold.
    for mut quiet in [
        vec![vec![0.0; 5 * FS as usize]; 2],
        pink(2, 5.0, -75.0),
        pink(2, 5.0, -63.0),
    ] {
        // The block the sound stopped in is still audible, and counts one
        // block later.
        run(&mut engine, &mut part(&quiet, 0.0..0.3));
        let held = engine.levels().gain_db;
        run(&mut engine, &mut quiet);
        assert_eq!(engine.levels().gain_db, held);
        assert!((held - settled.gain_db).abs() < 0.5, "{held}");
    }
}

#[test]
fn pauses_between_words_do_not_pump_the_gain() {
    // 0.7 s of sound, 0.5 s of near silence, as between phrases.
    let mut data = pink(2, 30.0, -30.0);
    for c in &mut data {
        for (i, s) in c.iter_mut().enumerate() {
            if (i as f64 / FS) % 1.2 > 0.7 {
                *s *= 0.001;
            }
        }
    }
    let mut engine = stereo(params(-18.0));
    run(&mut engine, &mut part(&data, 0.0..12.0));
    let (mut low, mut high) = (f32::MAX, f32::MIN);
    for second in 12..30 {
        for tenth in 0..10 {
            let at = f64::from(second) + f64::from(tenth) / 10.0;
            run(&mut engine, &mut part(&data, at..at + 0.1));
            low = low.min(engine.levels().gain_db);
            high = high.max(engine.levels().gain_db);
        }
    }
    assert!(high - low <= 0.5, "gain moved between {low} and {high}");
}

#[test]
fn the_lfe_is_not_measured_but_gets_the_gain() {
    let weights = [Weight::Unit, Weight::Unit, Weight::Excluded];
    for groups in [
        vec![vec![0, 1, 2]],
        // On its own it takes the gain of the group that measures.
        vec![vec![0, 1], vec![2]],
    ] {
        let mut engine = AutoGain::new(
            FS,
            &weights,
            groups.iter().map(|m| (m.as_slice(), params(-18.0))),
        );
        let mut data = pink(2, 12.0, -30.0);
        data.push(vec![0.01; data[0].len()]);
        // A loud LFE changes nothing about the measurement.
        for s in &mut data[2] {
            *s *= 50.0;
        }
        run(&mut engine, &mut data);
        let gain = engine.levels().gain_db;
        assert!((gain - 12.0).abs() < 0.5, "{gain}");
        let last = data[2].len() - 1;
        assert!((data[2][last] - 0.5 * 10f32.powf(gain / 20.0)).abs() < 1e-3);
    }
}

#[test]
fn side_channels_weigh_more() {
    let level = |weight| {
        let mut engine = AutoGain::new(FS, &[weight; 2], [(&[0, 1][..], params(-18.0))]);
        run(&mut engine, &mut pink(2, 4.0, -30.0));
        engine.levels().loudness_lufs
    };
    let extra = level(Weight::Side) - level(Weight::Unit);
    assert!((extra - 10.0 * 1.41f32.log10()).abs() < 0.01, "{extra}");
}

#[test]
fn separate_groups_are_normalised_separately() {
    let mut engine = AutoGain::new(
        FS,
        &STEREO,
        [(&[0][..], params(-23.0)), (&[1][..], params(-23.0))],
    );
    let mut data = pink(2, 16.0, -23.0);
    for s in &mut data[1] {
        *s *= 0.25;
    }
    run(&mut engine, &mut data);
    let loudness = |c: usize| short_term(&part(&data[c..=c], 13.0..16.0));
    assert!((loudness(0) - loudness(1)).abs() < 1.0);
    assert!((loudness(0) + 23.0).abs() < 1.0, "{}", loudness(0));
}

#[test]
fn the_window_is_the_crates_short_term_loudness() {
    let mut data = pink(2, 7.0, -30.0);
    // A level step, so that the window's length matters.
    for s in data.iter_mut().flat_map(|c| &mut c[4 * FS as usize..]) {
        *s *= 3.0;
    }
    // The window runs one block behind.
    let expected = short_term(&part(&data, 0.0..6.9));
    let mut engine = stereo(params(-18.0));
    run(&mut engine, &mut data.clone());
    let measured = f64::from(engine.levels().loudness_lufs);
    assert!(
        (measured - expected).abs() < 0.02,
        "{measured} against {expected}"
    );
}

#[test]
fn a_non_finite_sample_does_not_end_the_measurement() {
    let mut engine = stereo(params(-18.0));
    let mut bad = vec![vec![f32::NAN; BLOCK]; 2];
    run(&mut engine, &mut bad);
    run(&mut engine, &mut pink(2, 12.0, -30.0));
    assert!((engine.levels().gain_db - 12.0).abs() < 0.5);
}

#[test]
fn a_replacement_carries_on_and_bypass_returns_to_unity() {
    let mut old = stereo(params(-18.0));
    run(&mut old, &mut pink(2, 10.0, -30.0));
    let before = old.levels();

    // The same channels: nothing measured is lost.
    let mut new = stereo(params(-18.0));
    new.inherit(&mut old);
    assert_eq!(new.levels(), before);

    // Another grouping starts from the gain its channels had.
    let mut split = AutoGain::new(
        FS,
        &STEREO,
        [(&[0][..], params(-18.0)), (&[1][..], params(-18.0))],
    );
    split.inherit(&mut new);
    assert_eq!(split.levels(), before);

    let mut off = stereo(AutoGainParams {
        enabled: false,
        ..params(-18.0)
    });
    off.inherit(&mut split);
    assert!(!off.is_idle());
    run(&mut off, &mut pink(2, 0.1, -30.0));
    assert!(off.is_idle());
    let input = pink(2, 0.1, -30.0);
    let mut output = input.clone();
    run(&mut off, &mut output);
    assert_eq!(output, input);

    // Switched on again, it measures from the start.
    let mut again = stereo(params(-18.0));
    again.inherit(&mut off);
    assert_eq!(again.levels().loudness_lufs, f32::NEG_INFINITY);
}

#[test]
fn a_resumed_instance_starts_from_the_published_levels() {
    let mut engine = stereo(params(-18.0));
    engine.resume(|_| AutoGainLevels {
        loudness_lufs: -30.0,
        gain_db: 12.0,
    });
    assert_eq!(engine.levels().gain_db, 12.0);
    assert!((engine.levels().loudness_lufs + 30.0).abs() < 1e-3);
    run(&mut engine, &mut pink(2, 6.0, -30.0));
    assert!((engine.levels().gain_db - 12.0).abs() < 0.5);
}

/// Plays `data` as a volume control at `volume` hands it over, reporting the
/// volume `lag` frames after the audio changed.
fn run_at_volume(engine: &mut AutoGain, data: &mut [Vec<f32>], volume: f32, lag: usize) {
    data.iter_mut().flatten().for_each(|s| *s *= volume);
    let late = lag.min(data[0].len());
    let mut head: Vec<Vec<f32>> = data.iter().map(|c| c[..late].to_vec()).collect();
    run(engine, &mut head);
    engine.set_volume(volume);
    let mut tail: Vec<Vec<f32>> = data.iter().map(|c| c[late..].to_vec()).collect();
    run(engine, &mut tail);
    for (channel, (head, tail)) in data.iter_mut().zip(head.into_iter().zip(tail)) {
        *channel = [head, tail].concat();
    }
}

#[test]
fn a_volume_ahead_of_the_input_is_kept() {
    let mut engine = stereo(params(-18.0));
    let mut data = pink(2, 10.0, -23.0);
    run(&mut engine, &mut data);
    let settled = engine.levels();
    // Down and back up by 24 dB, reported half a block after the audio.
    for volume in [0.063, 1.0] {
        let data = pink(2, 7.0, -23.0);
        for chunk in 0..20 {
            let from = f64::from(chunk) * 0.2;
            let lag = if chunk == 0 { 2400 } else { 0 };
            run_at_volume(&mut engine, &mut part(&data, from..from + 0.2), volume, lag);
            let gain = engine.levels().gain_db;
            assert!(
                (gain - settled.gain_db).abs() <= 0.5,
                "gain moved from {} to {gain} at volume {volume}",
                settled.gain_db
            );
        }
        let mut rest = part(&data, 4.0..7.0);
        run_at_volume(&mut engine, &mut rest, volume, 0);
        let out = short_term(&rest) - 20.0 * f64::from(volume).log10();
        assert!((out + 18.0).abs() <= 0.5, "{out:.2} at volume {volume}");
    }
}

#[test]
fn a_gated_group_holds_its_gain_and_measures_nothing() {
    let mut engine = stereo(params(-18.0));
    run(&mut engine, &mut pink(2, 10.0, -30.0));
    let settled = engine.levels();

    engine.set_gated(0b11);
    run(&mut engine, &mut pink(2, 10.0, -45.0));
    let held = engine.levels();
    assert_eq!(held.gain_db, settled.gain_db);
    // Only the block that was complete before the gate closed still counts.
    assert!((held.loudness_lufs - settled.loudness_lufs).abs() < 0.2);

    // One channel still open: the group is heard, and follows.
    engine.set_gated(0b01);
    run(&mut engine, &mut pink(2, 10.0, -36.0));
    assert!((engine.levels().gain_db - settled.gain_db - 6.0).abs() < 0.7);
}
