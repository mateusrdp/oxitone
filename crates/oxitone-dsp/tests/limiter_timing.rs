//! Processing time per quantum of the limiter.
//! Run with `cargo test --release -p oxitone-dsp --test limiter_timing -- --nocapture`.

use std::hint::black_box;
use std::time::Instant;

use oxitone_dsp::dynamics::{Limiter, LimiterParams};

const FS: f32 = 48_000.0;
const QUANTUM: usize = 1024;
const ROUNDS: usize = 3000;

#[test]
#[cfg_attr(
    debug_assertions,
    ignore = "timing is only meaningful in release builds"
)]
fn time_per_quantum() {
    let budget_us = QUANTUM as f64 / f64::from(FS) * 1e6;
    println!("quantum {QUANTUM} frames @ {FS} Hz, budget {budget_us:.0} µs");
    oxitone_dsp::denormals::enable_flush_to_zero();
    let params = LimiterParams {
        ceiling_db: -1.0,
        release_s: 0.1,
        auto_release: false,
        true_peak: false,
    };
    // `amplitude` 0.1 stays under the ceiling; 2.0 is limited all the time.
    let cases = [
        ("idle", 0.1, 96, Some(params)),
        ("limiting", 2.0, 96, Some(params)),
        ("off", 2.0, 0, Some(params)),
        ("bypassed", 2.0, 0, None),
        (
            "auto",
            2.0,
            96,
            Some(LimiterParams {
                auto_release: true,
                ..params
            }),
        ),
        (
            "true peak",
            2.0,
            96,
            Some(LimiterParams {
                true_peak: true,
                ..params
            }),
        ),
    ];
    for (name, amplitude, lookahead, params) in cases {
        for channels in [2usize, 8] {
            let members: Vec<usize> = (0..channels).collect();
            let mut limiter = Limiter::new(
                FS,
                channels,
                lookahead,
                params.map(|p| (members.as_slice(), p)),
            );
            let source: Vec<Vec<f32>> = (0..channels)
                .map(|c| {
                    (0..QUANTUM)
                        .map(|i| amplitude * ((i * (c + 3)) as f32 * 0.037).sin())
                        .collect()
                })
                .collect();
            let mut data = source.clone();
            let mut best = f64::MAX;
            for _ in 0..ROUNDS {
                for (d, s) in data.iter_mut().zip(&source) {
                    d.copy_from_slice(s);
                }
                let mut slices: Vec<&mut [f32]> =
                    data.iter_mut().map(|b| b.as_mut_slice()).collect();
                let start = Instant::now();
                limiter.process(black_box(&mut slices));
                best = best.min(start.elapsed().as_secs_f64() * 1e6);
            }
            println!(
                "{name:10} {channels} ch: best {best:6.2} µs, {:6.3}% of budget",
                best / budget_us * 100.0
            );
            assert!(best < budget_us);
        }
    }
}
