//! Processing time per quantum of the noise gate: open, closed, moving
//! between the two, and disabled.
//! Run with `cargo test --release -p oxitone-dsp --test gate_timing -- --nocapture`.

use std::hint::black_box;
use std::time::Instant;

use oxitone_dsp::dynamics::{Gate, GateParams};

const FS: f32 = 48_000.0;
const QUANTUM: usize = 1024;
const ROUNDS: usize = 3000;

fn params(open_db: f32, enabled: bool) -> GateParams {
    GateParams {
        enabled,
        open_db,
        close_db: open_db - 6.0,
        attack_s: 0.002,
        hold_s: 0.1,
        release_s: 0.15,
        range_db: 40.0,
        sidechain_hz: 80.0,
    }
}

#[test]
#[cfg_attr(
    debug_assertions,
    ignore = "timing is only meaningful in release builds"
)]
fn time_per_quantum() {
    let budget_us = QUANTUM as f64 / f64::from(FS) * 1e6;
    println!("quantum {QUANTUM} frames @ {FS} Hz, budget {budget_us:.0} µs");
    oxitone_dsp::denormals::enable_flush_to_zero();
    // A tone at −20 dBFS: far over a −60 dB threshold (steadily open), far
    // under a 0 dB one (steadily closed), and a threshold at its own level
    // keeps the gate moving.
    let cases = [
        ("open", params(-60.0, true)),
        ("closed", params(0.0, true)),
        ("moving", params(-20.0, true)),
        ("disabled", params(-60.0, false)),
    ];
    for (name, case) in cases {
        for channels in [2usize, 8] {
            let members: Vec<usize> = (0..channels).collect();
            let mut gate = Gate::new(FS, channels, &members, &[], case);
            let source: Vec<Vec<f32>> = (0..channels)
                .map(|c| {
                    (0..QUANTUM)
                        .map(|i| 0.1 * ((i * (c + 3)) as f32 * 0.037).sin())
                        .collect()
                })
                .collect();
            let mut data = source.clone();
            // Settle into the case's state before timing.
            for _ in 0..200 {
                let mut slices: Vec<&mut [f32]> =
                    data.iter_mut().map(|b| b.as_mut_slice()).collect();
                gate.process(&mut slices);
            }
            let mut best = f64::MAX;
            for _ in 0..ROUNDS {
                for (d, s) in data.iter_mut().zip(&source) {
                    d.copy_from_slice(s);
                }
                let mut slices: Vec<&mut [f32]> =
                    data.iter_mut().map(|b| b.as_mut_slice()).collect();
                let start = Instant::now();
                gate.process(black_box(&mut slices));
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
