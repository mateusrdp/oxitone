//! Noise reduction: suppression, the delay it reports, independence from the
//! block size and the channels, and recovery from bad input.

use oxitone_dsp::denoise::Denoiser;
use oxitone_dsp::noise::PinkNoise;

const RATES: [u32; 6] = [48_000, 44_100, 96_000, 192_000, 16_000, 22_050];

fn noise(len: usize, level_db: f64, seed: u64) -> Vec<f32> {
    let mut signal = vec![0.0; len];
    PinkNoise::new(seed).fill(&mut signal, level_db);
    signal
}

/// Runs `channels` through `denoiser` in blocks of the sizes of `quanta`,
/// taken in turn.
fn run(denoiser: &mut Denoiser, channels: &mut [Vec<f32>], quanta: &[usize]) {
    let len = channels[0].len();
    let mut at = 0;
    for &quantum in quanta.iter().cycle() {
        let n = quantum.min(len - at);
        let mut block: Vec<&mut [f32]> = channels.iter_mut().map(|c| &mut c[at..at + n]).collect();
        denoiser.process(&mut block);
        at += n;
        if at == len {
            break;
        }
    }
}

fn rms_db(signal: &[f32]) -> f32 {
    let mean = signal.iter().map(|x| x * x).sum::<f32>() / signal.len() as f32;
    10.0 * (mean + 1e-20).log10()
}

/// The shift of `out` against `input`, up to `max_lag`, with the largest
/// correlation.
fn delay(input: &[f32], out: &[f32], from: usize, len: usize, max_lag: usize) -> usize {
    let correlation = |lag: usize| -> f64 {
        input[from..from + len]
            .iter()
            .zip(&out[from + lag..])
            .map(|(&a, &b)| f64::from(a) * f64::from(b))
            .sum()
    };
    (0..max_lag)
        .max_by(|&a, &b| correlation(a).total_cmp(&correlation(b)))
        .unwrap()
}

/// A short, smooth pulse, well inside every rate's band: linear-phase
/// filters move its peak by exactly their delay.
fn pulse(rate: u32) -> Vec<f32> {
    let rate = rate as f32;
    (0..rate as usize)
        .map(|i| {
            let t = i as f32 / rate - 0.25;
            0.5 * (-(t / 0.002).powi(2)).exp() * (std::f32::consts::TAU * 500.0 * t).cos()
        })
        .collect()
}

/// A second of white noise between silences, so its delay is unambiguous.
fn burst(rate: u32) -> Vec<f32> {
    let rate = rate as usize;
    let mut signal = vec![0.0; 2 * rate];
    let mut seed = 1u32;
    for x in &mut signal[rate / 2..rate] {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        *x = ((seed >> 16) as f32 - 32_768.0) / 131_072.0;
    }
    signal
}

#[test]
fn the_reported_latency_is_the_measured_one_at_every_rate() {
    for rate in RATES {
        // The dry signal gives the delay exactly. The denoised one is
        // checked too, within the sample the network's spectral gains can
        // move a correlation peak by.
        for (strength, input, tolerance) in [(0.0, pulse(rate), 0), (1.0, burst(rate), 1)] {
            let mut denoiser = Denoiser::new(rate, 1);
            denoiser.set_strength(0, strength);
            let mut channels = [input.clone()];
            run(&mut denoiser, &mut channels, &[1024]);
            let rate_frames = rate as usize;
            let measured = delay(
                &input,
                &channels[0],
                rate_frames / 8,
                rate_frames / 2,
                rate_frames / 10,
            );
            assert!(
                measured.abs_diff(denoiser.latency()) <= tolerance,
                "{rate} Hz, strength {strength}: {measured} against {}",
                denoiser.latency()
            );
        }
    }
    assert_eq!(Denoiser::new(48_000, 2).latency(), 1440);
}

#[test]
fn steady_noise_drops_by_more_than_20_db() {
    for rate in [48_000, 44_100] {
        let input = noise(4 * rate as usize, -40.0, 3);
        let mut channels = [input.clone()];
        run(&mut Denoiser::new(rate, 1), &mut channels, &[1024]);
        let settled = 2 * rate as usize;
        let change = rms_db(&channels[0][settled..]) - rms_db(&input[settled..]);
        assert!(change < -20.0, "{rate} Hz: {change} dB");
    }
}

#[test]
fn no_strength_is_the_delayed_input() {
    let input = noise(48_000, -20.0, 5);
    let mut channels = [input.clone()];
    let mut denoiser = Denoiser::new(48_000, 1);
    denoiser.set_strength(0, 0.0);
    // The first frame ramps from full strength.
    run(&mut denoiser, &mut channels, &[317]);
    let latency = denoiser.latency();
    assert_eq!(
        channels[0][latency + 480..],
        input[480..input.len() - latency]
    );
}

#[test]
fn the_block_size_does_not_change_the_output() {
    for rate in [48_000, 44_100] {
        let input = noise(rate as usize, -25.0, 7);
        let mut reference = [input.clone()];
        run(&mut Denoiser::new(rate, 1), &mut reference, &[480]);
        for quanta in [&[32][..], &[1024], &[8192], &[1, 479, 961, 7]] {
            let mut channels = [input.clone()];
            run(&mut Denoiser::new(rate, 1), &mut channels, quanta);
            assert_eq!(channels, reference, "{rate} Hz, {quanta:?}");
        }
    }
}

#[test]
fn channels_do_not_affect_each_other() {
    let (a, b) = (noise(24_000, -20.0, 9), noise(24_000, -35.0, 11));
    let mut both = [a.clone(), b.clone()];
    let mut denoiser = Denoiser::new(48_000, 2);
    denoiser.set_strength(1, 0.5);
    run(&mut denoiser, &mut both, &[256]);
    for (channel, input, strength) in [(0, a, 1.0), (1, b, 0.5)] {
        let mut alone = [input];
        let mut denoiser = Denoiser::new(48_000, 1);
        denoiser.set_strength(0, strength);
        run(&mut denoiser, &mut alone, &[256]);
        assert_eq!(both[channel], alone[0], "channel {channel}");
    }
}

#[test]
fn bad_samples_do_not_stay() {
    for rate in [48_000, 44_100] {
        let mut input = noise(2 * rate as usize, -30.0, 13);
        input[100] = f32::NAN;
        input[5000] = f32::INFINITY;
        input[9000] = 1e30;
        let mut channels = [input];
        let mut denoiser = Denoiser::new(rate, 1);
        run(&mut denoiser, &mut channels, &[1024]);
        assert!(channels[0].iter().all(|x| x.is_finite()));
        assert!(denoiser.voice().is_finite());
        assert!(rms_db(&channels[0][rate as usize..]) < -50.0);
    }
}
