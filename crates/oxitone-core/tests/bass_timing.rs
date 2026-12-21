//! Processing time per quantum of the bass enhancer, bypassed and active.
//! Run with `cargo test --release -p oxitone-core --test bass_timing -- --nocapture`.

use std::hint::black_box;
use std::time::Instant;

use oxitone_core::plugins::BassEnhancer;
use oxitone_core::{Chain, ChannelLayout, ChannelSettings, MeterWriter, Plugin};
use oxitone_dsp::bass::BassSettings;
use oxitone_dsp::noise::PinkNoise;

const FS: f64 = 48_000.0;
const QUANTUM: usize = 1024;
const ROUNDS: usize = 3000;

#[test]
#[cfg_attr(
    debug_assertions,
    ignore = "timing is only meaningful in release builds"
)]
fn time_per_quantum() {
    let budget_us = QUANTUM as f64 / FS * 1e6;
    println!("quantum {QUANTUM} frames @ {FS} Hz, budget {budget_us:.0} µs");
    oxitone_dsp::denormals::enable_flush_to_zero();
    for (name, layout) in [("2 ch", "FL,FR"), ("8 ch", "FL,FR,FC,LFE,RL,RR,SL,SR")] {
        let layout = ChannelLayout::parse(layout);
        let channels = layout.channels();
        for active in [false, true] {
            let (processor, mut control) = BassEnhancer.instantiate(
                FS,
                &layout,
                ChannelSettings::Bypassed,
                MeterWriter::detached(),
            );
            let mut chain = Chain::new(FS, QUANTUM, layout.clone(), vec![processor]);
            if active {
                let settings = BassSettings::default();
                control.apply(ChannelSettings::Groups {
                    groups: &[&settings],
                    channel_group: &vec![0; channels],
                });
            }
            let mut noise = vec![0.0f32; QUANTUM];
            PinkNoise::new(3).fill(&mut noise, -18.0);
            let mut data = vec![noise; channels];
            // Let the takeover crossfade finish before timing.
            for _ in 0..16 {
                let mut slices: Vec<&mut [f32]> =
                    data.iter_mut().map(|d| d.as_mut_slice()).collect();
                chain.process(&mut slices);
            }
            let mut best = f64::MAX;
            for _ in 0..ROUNDS {
                let mut slices: Vec<&mut [f32]> =
                    data.iter_mut().map(|d| d.as_mut_slice()).collect();
                let start = Instant::now();
                chain.process(black_box(&mut slices));
                best = best.min(start.elapsed().as_secs_f64() * 1e6);
            }
            let state = if active { "active" } else { "bypassed" };
            println!(
                "{name} {state:9}: best {best:6.1} µs, {:5.3}% of budget",
                best / budget_us * 100.0
            );
            assert!(best < budget_us);
        }
    }
}

#[test]
#[cfg_attr(
    debug_assertions,
    ignore = "timing is only meaningful in release builds"
)]
fn control_side_compensation_cost() {
    let settings = BassSettings::default();
    let mut best = f64::MAX;
    for _ in 0..5 {
        let start = Instant::now();
        black_box(oxitone_core::plugins::compensation(
            black_box(&settings),
            FS,
        ));
        best = best.min(start.elapsed().as_secs_f64() * 1e3);
    }
    println!("compensation for one distinct setting: best {best:.1} ms");
}
