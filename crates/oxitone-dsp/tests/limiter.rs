//! The limiter's ceiling, true peak, transparency, release and latency.

use ebur128::{EbuR128, Mode};
use oxitone_dsp::dynamics::{Limiter, LimiterParams};

const FS: f32 = 48_000.0;
const QUANTUM: usize = 1024;

fn params(ceiling_db: f32) -> LimiterParams {
    LimiterParams {
        ceiling_db,
        release_s: 0.1,
        auto_release: false,
        true_peak: false,
    }
}

fn linear(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

fn db(x: f32) -> f32 {
    20.0 * x.log10()
}

fn frames(rate: f32, seconds: f32) -> usize {
    (rate * seconds) as usize
}

/// One group of every channel.
fn limiter(rate: f32, channels: usize, lookahead: usize, params: LimiterParams) -> Limiter {
    let members: Vec<usize> = (0..channels).collect();
    Limiter::new(rate, channels, lookahead, [(members.as_slice(), params)])
}

/// Processes `data` in quanta.
fn run(limiter: &mut Limiter, data: &mut [Vec<f32>]) {
    let total = data[0].len();
    for start in (0..total).step_by(QUANTUM) {
        let end = total.min(start + QUANTUM);
        let mut buffers: Vec<&mut [f32]> = data.iter_mut().map(|c| &mut c[start..end]).collect();
        limiter.process(&mut buffers);
    }
}

fn peak(data: &[Vec<f32>]) -> f32 {
    data.iter().flatten().fold(0.0, |m, s| m.max(s.abs()))
}

fn noise(seed: u32) -> impl FnMut() -> f32 {
    let mut state = seed;
    move || {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (state >> 8) as f32 / (1 << 23) as f32 - 1.0
    }
}

/// Random noise up to +12 dB, full-scale square bursts and impulses.
fn hostile(rate: f32, seed: u32) -> Vec<f32> {
    let mut random = noise(seed);
    let block = frames(rate, 0.013);
    (0..frames(rate, 2.0))
        .map(|i| {
            let r = random();
            match (i / block) % 6 {
                0 => r * 4.0,
                1 => 0.05 * r,
                2 => 4.0 * if (i / 24) % 2 == 0 { 1.0 } else { -1.0 },
                3 if i % (block / 3) == 0 => 8.0f32.copysign(r),
                4 => r.signum(),
                _ => 0.0,
            }
        })
        .collect()
}

#[test]
fn no_sample_exceeds_the_ceiling() {
    for rate in [44_100.0, 48_000.0, 96_000.0, 192_000.0] {
        for ms in [0.0, 2.0, 5.0] {
            for (auto_release, true_peak) in [(false, false), (true, false), (false, true)] {
                let ceiling = -1.0;
                let p = LimiterParams {
                    auto_release,
                    true_peak,
                    release_s: 0.01,
                    ..params(ceiling)
                };
                let mut data = vec![hostile(rate, 1), hostile(rate, 2)];
                let lookahead = frames(rate, ms / 1000.0);
                run(&mut limiter(rate, 2, lookahead, p), &mut data);
                let peak = peak(&data);
                assert!(peak <= linear(ceiling), "{rate} Hz, {ms} ms: {}", db(peak));
                assert!(peak > linear(ceiling - 0.5), "it limits, not mutes: {peak}");
            }
        }
    }
}

/// True peak of the output, by the `ebur128` crate's 4× (2× from 96 kHz)
/// interpolator, in dBTP.
fn true_peak_db(rate: f32, data: &[Vec<f32>]) -> f32 {
    let mut meter = EbuR128::new(data.len() as u32, rate as u32, Mode::TRUE_PEAK).unwrap();
    let slices: Vec<&[f32]> = data.iter().map(Vec::as_slice).collect();
    meter.add_frames_planar_f32(&slices).unwrap();
    let peak = (0..data.len())
        .map(|c| meter.true_peak(c as u32).unwrap())
        .fold(0.0, f64::max);
    db(peak as f32)
}

fn sine(rate: f32, freq: f32, amplitude: f32, seconds: f32) -> Vec<f32> {
    // Faded in: an abrupt start is a step, not the sine under test.
    let fade = frames(rate, 0.01) as f32;
    (0..frames(rate, seconds))
        .map(|i| {
            let phase =
                std::f32::consts::TAU * freq * i as f32 / rate + std::f32::consts::FRAC_PI_4;
            amplitude * (i as f32 / fade).min(1.0) * phase.sin()
        })
        .collect()
}

/// Loud material with nothing near the Nyquist frequency: tones and noise
/// through a moving average, with level steps.
fn band_limited(rate: f32) -> Vec<f32> {
    let mut random = noise(3);
    let mut history = [0.0f32; 6];
    let block = frames(rate, 0.05);
    (0..frames(rate, 3.0))
        .map(|i| {
            history[i % history.len()] = random();
            let t = i as f32 / rate;
            let tones = (std::f32::consts::TAU * 997.0 * t).sin()
                + (std::f32::consts::TAU * 9_973.0 * t).sin();
            let level = [0.3, 2.0, 0.8, 4.0][(i / block) % 4];
            level * (0.3 * tones + history.iter().sum::<f32>() / 4.0)
        })
        .collect()
}

#[test]
fn true_peak_holds_the_signal_between_samples_under_the_ceiling() {
    let p = LimiterParams {
        true_peak: true,
        ..params(-1.0)
    };
    for rate in [44_100.0, 48_000.0, 96_000.0] {
        for ms in [2.0, 5.0] {
            // A quarter of the rate, sampled 45° off its peaks: the samples
            // read 3 dB under the wave.
            for (name, signal) in [
                ("fs/4", sine(rate, rate / 4.0, 2.0, 1.0)),
                ("band-limited", band_limited(rate)),
            ] {
                let mut data = vec![signal];
                run(
                    &mut limiter(rate, 1, frames(rate, ms / 1000.0), p),
                    &mut data,
                );
                let measured = true_peak_db(rate, &data);
                println!("{rate} Hz, {ms} ms, {name}: {measured:.3} dBTP");
                assert!(measured <= -1.0 + 0.1, "{rate} {ms} {name}: {measured}");
            }
        }
    }
}

#[test]
fn without_true_peak_the_wave_passes_the_ceiling_between_samples() {
    let mut data = vec![sine(FS, FS / 4.0, 2.0, 1.0)];
    run(&mut limiter(FS, 1, 96, params(-1.0)), &mut data);
    assert!(true_peak_db(FS, &data) > 1.0);
}

/// Full-scale squares and impulses have content up to the Nyquist
/// frequency, where interpolators disagree; recorded, with a loose bound.
#[test]
fn true_peak_of_the_worst_case() {
    let p = LimiterParams {
        true_peak: true,
        ..params(-1.0)
    };
    for rate in [44_100.0, 48_000.0] {
        let mut data = vec![hostile(rate, 5)];
        run(&mut limiter(rate, 1, frames(rate, 0.002), p), &mut data);
        let measured = true_peak_db(rate, &data);
        println!("{rate} Hz hostile: {measured:.3} dBTP");
        assert!(measured <= -1.0 + 1.0, "{measured}");
    }
}

#[test]
fn a_signal_under_the_ceiling_is_only_delayed() {
    for (lookahead, true_peak) in [(0, false), (96, false), (240, true)] {
        let p = LimiterParams {
            true_peak,
            ..params(-1.0)
        };
        let input = sine(FS, 997.0, linear(-1.3), 1.0);
        let mut data = vec![input.clone(); 2];
        let mut l = limiter(FS, 2, lookahead, p);
        assert_eq!(l.latency(), lookahead);
        run(&mut l, &mut data);
        assert!(data[0][..lookahead].iter().all(|&s| s == 0.0));
        assert_eq!(data[0][lookahead..], input[..input.len() - lookahead]);
        assert_eq!(l.levels().gain_db, 0.0);
    }
}

#[test]
fn an_impulse_arrives_the_latency_later() {
    for lookahead in [0, 1, 96, 240, Limiter::MAX_LOOKAHEAD] {
        let mut data = vec![vec![0.0; 4096]];
        data[0][100] = 0.5;
        run(&mut limiter(FS, 1, lookahead, params(-1.0)), &mut data);
        let at = data[0].iter().position(|&s| s != 0.0);
        assert_eq!(at, Some(100 + lookahead));
    }
}

/// Seconds for the reduction left after `burst` to fall to 1/e.
fn recovery(params: LimiterParams, burst: &[f32]) -> f32 {
    let mut l = limiter(FS, 1, 0, params);
    run(&mut l, &mut [burst.to_vec()]);
    let step = 48;
    let quiet = || vec![vec![0.01; step]];
    run(&mut l, &mut quiet());
    let first = l.levels().gain_db;
    for block in 1..10_000 {
        run(&mut l, &mut quiet());
        if l.levels().gain_db > first * (-1.0f32).exp() {
            return (block * step) as f32 / FS;
        }
    }
    f32::INFINITY
}

#[test]
fn the_release_time_constant_is_as_set() {
    for release_s in [0.05, 0.1, 0.5] {
        let p = LimiterParams {
            release_s,
            ..params(-6.0)
        };
        let measured = recovery(p, &vec![1.0; 4800]);
        assert!(
            (measured / release_s - 1.0).abs() < 0.05,
            "{release_s}: {measured}"
        );
    }
}

#[test]
fn auto_release_holds_longer_after_dense_peaks() {
    let p = LimiterParams {
        auto_release: true,
        ..params(-6.0)
    };
    // One click, and two seconds of full-scale material.
    let mut click = vec![0.01; 4800];
    click[4799] = 1.0;
    let single = recovery(p, &click);
    let dense = recovery(p, &vec![1.0; 96_000]);
    assert!(single < 0.06, "one peak: {single} s");
    assert!(dense > 0.5, "dense peaks: {dense} s");
}

#[test]
fn a_group_shares_one_gain_and_another_keeps_its_own() {
    let mut l = Limiter::new(
        FS,
        3,
        96,
        [(&[0, 1][..], params(-6.0)), (&[2][..], params(-12.0))],
    );
    let mut data = vec![vec![1.0; 9600], vec![0.25; 9600], vec![0.1; 9600]];
    run(&mut l, &mut data);
    let last = |c: usize| data[c][9599];
    assert!((db(last(0)) + 6.0).abs() < 0.01);
    assert!((last(1) / last(0) - 0.25).abs() < 1e-3, "linked");
    assert_eq!(last(2), 0.1, "under its own ceiling");
}
