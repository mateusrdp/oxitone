//! Processing time per quantum of the auto gain.
//! Run with `cargo test --release -p oxitone-dsp --test auto_gain_timing -- --nocapture`.

use std::hint::black_box;
use std::time::Instant;

use oxitone_dsp::auto_gain::{AutoGain, AutoGainParams, Weight};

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
    // Name, target, boost limit and rate. The input is near -23 LUFS: with no
    // boost allowed the gain stays at 0 dB; a small limit is reached at once
    // and applied steadily; a huge one keeps the gain moving.
    let cases = [
        ("unity", -18.0, 0.0, 3.0, true),
        ("steady gain", -18.0, 3.0, 6.0, true),
        ("ramping", 60.0, 1000.0, 0.001, true),
        ("bypassed", -18.0, 3.0, 3.0, false),
    ];
    for (name, target_lufs, max_boost_db, rate_db_per_s, enabled) in cases {
        for channels in [2usize, 8] {
            let members: Vec<usize> = (0..channels).collect();
            let weights = vec![Weight::Unit; channels];
            let params = AutoGainParams {
                enabled,
                target_lufs,
                max_boost_db,
                rate_db_per_s,
            };
            let mut engine = AutoGain::new(FS, &weights, [(members.as_slice(), params)]);
            let source: Vec<Vec<f32>> = (0..channels)
                .map(|c| {
                    (0..QUANTUM)
                        .map(|i| 0.1 * ((i * (c + 3)) as f32 * 0.037).sin())
                        .collect()
                })
                .collect();
            let mut data = source.clone();
            // Best quantum without and with the end of a 100 ms block.
            let (mut plain, mut ending) = (f64::MAX, f64::MAX);
            let block = (FS / 10.0) as usize;
            let mut left = block;
            for round in 0..ROUNDS {
                for (d, s) in data.iter_mut().zip(&source) {
                    d.copy_from_slice(s);
                }
                let mut slices: Vec<&mut [f32]> =
                    data.iter_mut().map(|b| b.as_mut_slice()).collect();
                let start = Instant::now();
                engine.process(black_box(&mut slices));
                let time = start.elapsed().as_secs_f64() * 1e6;
                let ends = left <= QUANTUM;
                left = (left + block - QUANTUM) % block;
                if left == 0 {
                    left = block;
                }
                // The first seconds fill the window.
                if round >= 200 {
                    let best = if ends { &mut ending } else { &mut plain };
                    *best = best.min(time);
                }
            }
            println!(
                "{name:12} {channels} ch: best {plain:6.2} µs, block end {ending:6.2} µs, \
                 {:6.3}% of budget",
                ending / budget_us * 100.0
            );
            assert!(ending < budget_us);
        }
    }
}
