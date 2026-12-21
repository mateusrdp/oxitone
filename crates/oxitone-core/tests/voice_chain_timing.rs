//! Processing time per quantum of the whole input chain with the Microphone
//! built-in. Run with
//! `cargo test --release -p oxitone-core --test voice_chain_timing -- --nocapture`.

use std::hint::black_box;
use std::sync::Arc;
use std::time::Instant;

use oxitone_core::presets::builtin_profiles;
use oxitone_core::{ChainController, ChannelLayout, Meters, PipelineKind, Registry};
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
    let registry = Arc::new(Registry::builtin());
    let (_, microphone) = builtin_profiles(&registry, PipelineKind::Input)
        .pop()
        .expect("Microphone is the last input built-in");
    for layout in ["MONO", "FL,FR"] {
        let layout = ChannelLayout::parse(layout);
        let channels = layout.channels();
        let meters = Meters::new(registry.len());
        let mut controller = ChainController::new(
            registry.clone(),
            PipelineKind::Input,
            meters,
            microphone.clone(),
        );
        let mut chain = controller.build(FS, QUANTUM, &layout);
        // Loud enough that every stage works.
        let source: Vec<Vec<f32>> = (0..channels)
            .map(|c| {
                let mut data = vec![0.0; QUANTUM];
                PinkNoise::new(c as u64 + 1).fill(&mut data, -20.0);
                data
            })
            .collect();
        let mut data = source.clone();
        let (mut best, mut total) = (f64::MAX, 0.0);
        for _ in 0..ROUNDS {
            for (d, s) in data.iter_mut().zip(&source) {
                d.copy_from_slice(s);
            }
            let mut slices: Vec<&mut [f32]> = data.iter_mut().map(Vec::as_mut_slice).collect();
            let start = Instant::now();
            chain.process(black_box(&mut slices));
            let us = start.elapsed().as_secs_f64() * 1e6;
            best = best.min(us);
            total += us;
        }
        let mean = total / ROUNDS as f64;
        println!(
            "{channels} ch: mean {mean:.0} µs, best {best:.0} µs ({:.2} % of budget)",
            mean / budget_us * 100.0
        );
    }
}
