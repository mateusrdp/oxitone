//! The bass enhancer through the plugin interface: what it adds, what it
//! must not add, its loudness, and whether it clicks.

use std::f64::consts::TAU;

use oxitone_core::plugins::{BassEnhancer, compensation};
use oxitone_core::{
    Chain, ChannelLayout, ChannelSettings, MeterWriter, Plugin, PluginControl, PluginSettings,
};
use oxitone_dsp::bass::BassSettings;
use oxitone_dsp::loudness::KWeighting;
use oxitone_dsp::noise::PinkNoise;
use oxitone_dsp::{BiquadSpec, Coefficients, FilterKind};

const BLOCK: usize = 1024;

/// A bass enhancer in a chain, with the control that updates it.
struct Rig {
    chain: Chain,
    control: Box<dyn PluginControl>,
    channels: usize,
}

fn with_settings<R>(
    settings: Option<BassSettings>,
    channels: usize,
    f: impl FnOnce(ChannelSettings<'_>) -> R,
) -> R {
    match settings {
        None => f(ChannelSettings::Bypassed),
        Some(s) => {
            let groups: [&dyn PluginSettings; 1] = [&s];
            let channel_group = vec![0; channels];
            f(ChannelSettings::Groups {
                groups: &groups,
                channel_group: &channel_group,
            })
        }
    }
}

impl Rig {
    fn new(sample_rate: f64, channels: usize, settings: Option<BassSettings>) -> Rig {
        let layout = ChannelLayout::parse(&["FL", "FR"][..channels].join(","));
        let (processor, control) = with_settings(settings, channels, |initial| {
            BassEnhancer.instantiate(sample_rate, &layout, initial, MeterWriter::detached())
        });
        Rig {
            chain: Chain::new(sample_rate, BLOCK, layout, vec![processor]),
            control,
            channels,
        }
    }

    fn set(&mut self, settings: Option<BassSettings>) {
        let channels = self.channels;
        with_settings(settings, channels, |s| self.control.apply(s));
    }

    /// Processes `data` in place, block by block, from frame `from` to `to`.
    fn run(&mut self, data: &mut [Vec<f32>], from: usize, to: usize) {
        for start in (from..to).step_by(BLOCK) {
            let end = (start + BLOCK).min(to);
            let mut slices: Vec<&mut [f32]> = data.iter_mut().map(|d| &mut d[start..end]).collect();
            self.chain.process(&mut slices);
        }
    }

    fn process(&mut self, input: &[f32]) -> Vec<f32> {
        let mut data = vec![input.to_vec(); self.channels];
        self.run(&mut data, 0, input.len());
        data.swap_remove(0)
    }
}

fn sine(fs: f64, freq: f64, amplitude: f64, frames: usize) -> Vec<f32> {
    (0..frames)
        .map(|n| (amplitude * (TAU * freq * n as f64 / fs).sin()) as f32)
        .collect()
}

/// Amplitude of the component at `freq` over whole periods.
fn component(x: &[f32], freq: f64, fs: f64) -> f64 {
    let (mut re, mut im) = (0.0, 0.0);
    for (n, &v) in x.iter().enumerate() {
        let phase = TAU * freq * n as f64 / fs;
        re += f64::from(v) * phase.cos();
        im += f64::from(v) * phase.sin();
    }
    2.0 * re.hypot(im) / x.len() as f64
}

fn db(ratio: f64) -> f64 {
    20.0 * ratio.log10()
}

/// Gain of a cascade of the plugin's sections at `freq`.
fn gain(stages: &[Coefficients], freq: f64, fs: f64) -> f64 {
    10f64.powf(stages.iter().map(|c| c.magnitude_db(freq, fs)).sum::<f64>() / 20.0)
}

fn max_step(x: &[f32]) -> f32 {
    x.windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0, f32::max)
}

#[test]
fn a_60_hz_sine_gets_the_designed_harmonics() {
    let fs = 48_000.0;
    // Each case keeps the driven band under the polynomial's knee (0.5).
    let cases = [
        (0.5, 0.0, 6.0, 0.25),
        (1.0, 0.3, 6.0, 0.12),
        (0.8, 1.0, 12.0, 0.1),
        (0.4, 0.6, 0.0, 0.5),
    ];
    for (amount, harmonics, drive_db, amplitude) in cases {
        let s = BassSettings {
            amount,
            harmonics,
            drive_db,
            ..BassSettings::default()
        };
        let level = compensation(&s, fs);
        let mut rig = Rig::new(fs, 2, Some(s));
        // Whole periods of 60 Hz (800 frames each), after the filters settle.
        let out = rig.process(&sine(fs, 60.0, amplitude, 24_000 + 48_000));
        let out = &out[24_000..];

        // The band entering the polynomial, and what the floor lets through.
        let band = amplitude * gain(&s.low_pass(fs), 60.0, fs);
        let u = 10f64.powf(drive_db / 20.0) * band;
        assert!(
            u <= oxitone_dsp::bass::KNEE as f64,
            "inside the exact range: {u}"
        );
        for (freq, drive_term) in [
            (120.0, (1.0 - harmonics) * 0.5 * u * u),
            (180.0, harmonics * 0.25 * u.powi(3)),
        ] {
            let expected = level * amount * drive_term * gain(&s.high_pass(fs), freq, fs);
            let measured = component(out, freq, fs);
            if drive_term == 0.0 {
                assert!(measured < 1e-6, "{freq} Hz is not asked for: {measured}");
                continue;
            }
            assert!(
                db(measured / expected).abs() < 0.5,
                "{freq} Hz, {s:?} at {amplitude}: measured {measured}, designed {expected}"
            );
        }
    }
}

/// Peak level of what the plugin added above 12 kHz, in dBFS.
fn added_above_12k(fs: f64, settings: &BassSettings, input: &[f32]) -> f64 {
    let mut rig = Rig::new(fs, 1, Some(*settings));
    let level = compensation(settings, fs);
    let out = rig.process(input);
    let added: Vec<f32> = out
        .iter()
        .zip(input)
        .map(|(&o, &i)| o - level as f32 * i)
        .collect();
    let section = Coefficients::design(
        &BiquadSpec {
            kind: FilterKind::HighPass,
            freq: 12_000.0,
            gain_db: 0.0,
            q: std::f64::consts::FRAC_1_SQRT_2,
        },
        fs,
    );
    let mut state = [[0.0f64; 2]; 2];
    let mut peak = 0.0f64;
    // The whole signal goes through, so the filter has settled by the time
    // the peak is looked for.
    for (n, &x) in added.iter().enumerate() {
        let mut v = f64::from(x);
        for s in &mut state {
            let y = section.b0 * v + s[0];
            s[0] = section.b1 * v - section.a1 * y + s[1];
            s[1] = section.b2 * v - section.a2 * y;
            v = y;
        }
        if n >= BLOCK {
            peak = peak.max(v.abs());
        }
    }
    db(peak.max(1e-12))
}

#[test]
fn nothing_is_added_above_12_khz_while_the_band_is_inside_the_polynomial() {
    // The strongest drive, with bass loud enough that the driven band just
    // reaches the knee.
    let worst = BassSettings {
        amount: 1.0,
        harmonics: 1.0,
        drive_db: 12.0,
        scope_hz: 250.0,
        floor_hz: 10.0,
    };
    for fs in [44_100.0, 48_000.0, 96_000.0] {
        for freq in [40.0, 60.0, 130.0, 250.0] {
            let band = oxitone_dsp::bass::KNEE as f64 / 4.0 / gain(&worst.low_pass(fs), freq, fs);
            let level = added_above_12k(fs, &worst, &sine(fs, freq, band, fs as usize));
            assert!(level < -100.0, "{freq} Hz at {fs}: {level} dBFS");
        }
    }
}

#[test]
fn overdriven_bass_adds_only_the_edges_of_a_flattened_wave() {
    // Past the knee the band is a flattened wave and its edges are high
    // frequency content (D84). The easing keeps it far under what a hard
    // clamp would make (−26 dBFS at the first of these).
    for (freq, drive_db, ceiling) in [
        (40.0, 12.0, -60.0),
        (120.0, 6.0, -60.0),
        (250.0, 12.0, -35.0),
    ] {
        let s = BassSettings {
            amount: 1.0,
            harmonics: 0.5,
            drive_db,
            scope_hz: 250.0,
            floor_hz: 10.0,
        };
        for fs in [44_100.0, 96_000.0] {
            let level = added_above_12k(fs, &s, &sine(fs, freq, 1.0, fs as usize));
            println!("{freq} Hz, +{drive_db} dB, {fs}: {level:.1} dBFS above 12 kHz");
            assert!(level < ceiling, "{freq} Hz at {fs}: {level} dBFS");
        }
    }
}

fn loudness_change_db(fs: f64, settings: &BassSettings, rms_dbfs: f64) -> f64 {
    let mut noise = vec![0.0f32; 8 * fs as usize];
    // A seed the compensation does not use.
    PinkNoise::new(99).fill(&mut noise, rms_dbfs);
    let out = Rig::new(fs, 1, Some(*settings)).process(&noise);
    let skip = fs as usize / 2;
    let k = |x: &[f32]| KWeighting::new(fs).mean_square(&x[skip..]);
    10.0 * (k(&out) / k(&noise)).log10()
}

#[test]
fn switching_on_keeps_the_loudness_of_pink_noise() {
    let fs = 48_000.0;
    let default = BassSettings::default();
    let strong = BassSettings {
        amount: 1.0,
        harmonics: 0.7,
        drive_db: 12.0,
        ..default
    };
    for s in [default, strong] {
        let at_reference = loudness_change_db(fs, &s, -18.0);
        assert!(
            at_reference.abs() < 0.1,
            "{s:?}: {at_reference} LU at reference"
        );
        for offset in [-6.0, 6.0] {
            let change = loudness_change_db(fs, &s, -18.0 + offset);
            println!("{s:?}: {change:+.2} LU at {offset:+} dB");
        }
    }
    for offset in [-6.0, 6.0] {
        let change = loudness_change_db(fs, &default, -18.0 + offset);
        assert!(change.abs() < 0.5, "default at {offset:+} dB: {change} LU");
    }
}

#[test]
fn compensation_grows_with_the_amount() {
    let fs = 48_000.0;
    let at = |amount| {
        compensation(
            &BassSettings {
                amount,
                ..BassSettings::default()
            },
            fs,
        )
    };
    assert_eq!(at(0.0), 1.0);
    let gains: Vec<f64> = [0.25, 0.5, 0.75, 1.0].map(at).to_vec();
    assert!(gains.windows(2).all(|w| w[1] < w[0]), "{gains:?}");
    assert!(gains[3] > 0.5, "stays within 6 dB: {gains:?}");
}

#[test]
fn bypassed_it_is_bit_exact_and_so_when_the_amount_is_zero() {
    let fs = 48_000.0;
    let mut noise = vec![0.0f32; 4 * BLOCK];
    PinkNoise::new(3).fill(&mut noise, -12.0);
    assert_eq!(Rig::new(fs, 2, None).process(&noise), noise);
    let none = BassSettings {
        amount: 0.0,
        ..BassSettings::default()
    };
    assert_eq!(Rig::new(fs, 2, Some(none)).process(&noise), noise);

    // On, then off again: once the ramp is over it is the input again.
    let mut rig = Rig::new(fs, 2, None);
    let mut data = vec![noise.clone(); 2];
    rig.run(&mut data, 0, 2 * BLOCK);
    rig.set(Some(BassSettings::default()));
    rig.run(&mut data, 2 * BLOCK, 4 * BLOCK);
    assert_ne!(data[0][3 * BLOCK..], noise[3 * BLOCK..], "it was on");
    rig.set(None);
    let mut again = vec![noise.clone(); 2];
    rig.run(&mut again, 0, 4 * BLOCK);
    assert_eq!(again[0][2 * BLOCK..], noise[2 * BLOCK..]);
}

/// The most the dry sine, the doubled and the tripled harmonics can
/// change from one sample to the next, with room for the compensation.
fn step_bound(fs: f64, freq: f64, amplitude: f64) -> f32 {
    let slope = |f: f64, a: f64| a * TAU * f / fs;
    (1.05 * (slope(freq, amplitude) + slope(2.0 * freq, amplitude) + slope(3.0 * freq, amplitude)))
        as f32
}

#[test]
fn turning_it_on_and_off_does_not_click() {
    let fs = 48_000.0;
    let (freq, amplitude) = (80.0, 0.5);
    let input = sine(fs, freq, amplitude, 12 * BLOCK);
    let bound = step_bound(fs, freq, amplitude);
    let mut rig = Rig::new(fs, 2, None);
    let mut data = vec![input.clone(); 2];
    rig.run(&mut data, 0, 4 * BLOCK);
    rig.set(Some(BassSettings::default()));
    rig.run(&mut data, 4 * BLOCK, 8 * BLOCK);
    rig.set(None);
    rig.run(&mut data, 8 * BLOCK, 12 * BLOCK);
    let step = max_step(&data[0][BLOCK..]);
    assert!(step <= bound, "largest step {step} against {bound}");

    // A switch without the ramp is what the bound is there to catch.
    let steady = Rig::new(fs, 1, Some(BassSettings::default())).process(&input);
    let mut hard = input.clone();
    hard[6 * BLOCK..].copy_from_slice(&steady[6 * BLOCK..]);
    assert!(
        max_step(&hard) > bound,
        "{} against {bound}",
        max_step(&hard)
    );
}

#[test]
fn moving_every_control_does_not_click() {
    let fs = 48_000.0;
    // Quiet enough that the strongest drive stays near the polynomial's knee.
    let (freq, amplitude) = (80.0, 0.15);
    let input = sine(fs, freq, amplitude, 22 * BLOCK);
    let bound = step_bound(fs, freq, amplitude);
    let base = BassSettings::default();
    let moves = [
        BassSettings {
            amount: 1.0,
            ..base
        },
        BassSettings {
            drive_db: 18.0,
            ..base
        },
        BassSettings {
            harmonics: 1.0,
            ..base
        },
        BassSettings {
            scope_hz: 200.0,
            ..base
        },
        BassSettings {
            floor_hz: 80.0,
            ..base
        },
        base,
    ];
    let mut rig = Rig::new(fs, 2, Some(base));
    let mut data = vec![input.clone(); 2];
    rig.run(&mut data, 0, 4 * BLOCK);
    for (i, s) in moves.iter().enumerate() {
        rig.set(Some(*s));
        rig.run(&mut data, (4 + 3 * i) * BLOCK, (7 + 3 * i) * BLOCK);
    }
    for channel in &data {
        let step = max_step(&channel[2 * BLOCK..]);
        assert!(step <= bound, "largest step {step} against {bound}");
    }
}

#[test]
fn channel_groups_with_their_own_settings_are_kept_apart() {
    let fs = 48_000.0;
    let layout = ChannelLayout::parse("FL,FR");
    let (front, other) = (
        BassSettings::default(),
        BassSettings {
            amount: 0.0,
            ..BassSettings::default()
        },
    );
    let groups: [&dyn PluginSettings; 2] = [&front, &other];
    let (processor, _) = BassEnhancer.instantiate(
        fs,
        &layout,
        ChannelSettings::Groups {
            groups: &groups,
            channel_group: &[0, 1],
        },
        MeterWriter::detached(),
    );
    let mut chain = Chain::new(fs, BLOCK, layout, vec![processor]);
    let input = sine(fs, 60.0, 0.5, 8 * BLOCK);
    let mut data = vec![input.clone(); 2];
    for start in (0..8 * BLOCK).step_by(BLOCK) {
        let mut slices: Vec<&mut [f32]> = data
            .iter_mut()
            .map(|d| &mut d[start..start + BLOCK])
            .collect();
        chain.process(&mut slices);
    }
    assert_eq!(data[1], input, "the channel set to nothing is untouched");
    assert_ne!(data[0], input);
}
