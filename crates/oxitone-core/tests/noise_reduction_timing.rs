//! Processing time per quantum of the noise reduction, and the time to build
//! it. Run with
//! `cargo test --release -p oxitone-core --test noise_reduction_timing -- --nocapture`.

use std::hint::black_box;
use std::time::Instant;

use oxitone_core::plugins::{NoiseReduction, NoiseReductionSettings};
use oxitone_core::{ChannelLayout, ChannelSettings, MeterWriter, Plugin, PluginSettings};
use oxitone_dsp::noise::PinkNoise;

const QUANTUM: usize = 1024;
const ROUNDS: usize = 3000;

#[test]
#[cfg_attr(
    debug_assertions,
    ignore = "timing is only meaningful in release builds"
)]
fn time_per_quantum() {
    oxitone_dsp::denormals::enable_flush_to_zero();
    let settings = NoiseReductionSettings::default();
    for fs in [48_000.0, 44_100.0, 96_000.0] {
        let budget_us = QUANTUM as f64 / fs * 1e6;
        println!("quantum {QUANTUM} frames @ {fs} Hz, budget {budget_us:.0} µs");
        for (name, enabled) in [("on", true), ("bypassed", false)] {
            for layout in ["FL,FR", "FL,FR,FC,LFE,RL,RR,SL,SR"] {
                let layout = ChannelLayout::parse(layout);
                let channels = layout.channels();
                let channel_group = vec![0; channels];
                let refs: [&dyn PluginSettings; 1] = [&settings];
                let initial = if enabled {
                    ChannelSettings::Groups {
                        groups: &refs,
                        channel_group: &channel_group,
                    }
                } else {
                    ChannelSettings::Bypassed
                };
                let built = Instant::now();
                let (mut processor, _control) =
                    NoiseReduction.instantiate(fs, &layout, initial, MeterWriter::detached());
                let build_ms = built.elapsed().as_secs_f64() * 1e3;
                processor.prepare(fs, QUANTUM, &layout);
                // Noise, so that the network runs: it skips silent frames.
                let source: Vec<Vec<f32>> = (0..channels)
                    .map(|c| {
                        let mut noise = vec![0.0; QUANTUM];
                        PinkNoise::new(c as u64 + 1).fill(&mut noise, -30.0);
                        noise
                    })
                    .collect();
                let mut data = source.clone();
                // A quantum holds two or three frames, so the mean is what the
                // filter costs and the best is a quantum with two.
                let (mut best, mut total) = (f64::MAX, 0.0);
                for _ in 0..ROUNDS {
                    for (d, s) in data.iter_mut().zip(&source) {
                        d.copy_from_slice(s);
                    }
                    let mut slices: Vec<&mut [f32]> =
                        data.iter_mut().map(|b| b.as_mut_slice()).collect();
                    let start = Instant::now();
                    processor.process(black_box(&mut slices));
                    let us = start.elapsed().as_secs_f64() * 1e6;
                    best = best.min(us);
                    total += us;
                }
                let mean = total / ROUNDS as f64;
                println!(
                    "{name:9} {channels} ch: best {best:8.2} µs, mean {mean:8.2} µs \
                     ({:6.3}% of budget), built in {build_ms:.2} ms",
                    mean / budget_us * 100.0
                );
                assert!(best < budget_us);
            }
        }
    }
}
