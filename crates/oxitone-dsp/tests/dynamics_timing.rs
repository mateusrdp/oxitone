//! Processing time per quantum of the dynamics core, and of its fast
//! logarithm and exponential against `std`.
//! Run with `cargo test --release -p oxitone-dsp --test dynamics_timing -- --nocapture`.

use std::hint::black_box;
use std::time::Instant;

use oxitone_dsp::dynamics::{Curve, CurveKind, DetectorMode, Dynamics, DynamicsParams, fastmath};

const FS: f32 = 48_000.0;
const QUANTUM: usize = 1024;
const ROUNDS: usize = 3000;

fn params(detector: DetectorMode, sidechain_hz: Option<f32>, lookahead: usize) -> DynamicsParams {
    DynamicsParams {
        detector,
        sidechain_hz,
        curve: Curve {
            kind: CurveKind::Compress,
            threshold_db: -30.0,
            ratio: 4.0,
            knee_db: 6.0,
            range_db: 60.0,
        },
        attack_s: 0.005,
        release_s: 0.1,
        lookahead,
        ..DynamicsParams::UNITY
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
    let cases = [
        ("peak", params(DetectorMode::Peak, None, 0)),
        (
            "rms + sidechain high-pass",
            params(DetectorMode::Rms, Some(80.0), 0),
        ),
        (
            "peak + 2 ms lookahead",
            params(DetectorMode::Peak, None, 96),
        ),
        (
            "rms + high-pass + lookahead",
            params(DetectorMode::Rms, Some(80.0), 96),
        ),
    ];
    for (name, case) in cases {
        for channels in [2usize, 8] {
            let mut dynamics = Dynamics::new(FS, &vec![true; channels], 960, case);
            let mut data: Vec<Vec<f32>> = (0..channels)
                .map(|c| {
                    (0..QUANTUM)
                        .map(|i| 0.6 * ((i * (c + 3)) as f32 * 0.037).sin())
                        .collect()
                })
                .collect();
            let source = data.clone();
            let mut best = f64::MAX;
            for _ in 0..ROUNDS {
                for (d, s) in data.iter_mut().zip(&source) {
                    d.copy_from_slice(s);
                }
                let mut slices: Vec<&mut [f32]> =
                    data.iter_mut().map(|b| b.as_mut_slice()).collect();
                let start = Instant::now();
                dynamics.process(black_box(&mut slices));
                best = best.min(start.elapsed().as_secs_f64() * 1e6);
            }
            println!(
                "{name:30} {channels} ch: best {best:6.1} µs, {:5.3}% of budget",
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
fn fast_log2_and_exp2_against_std() {
    let values: Vec<f32> = (0..QUANTUM).map(|i| 1e-6 + i as f32 * 0.00093).collect();
    let mut out = vec![0.0f32; QUANTUM];
    let mut time = |f: &dyn Fn(f32) -> f32| -> f64 {
        let mut best = f64::MAX;
        for _ in 0..ROUNDS {
            let start = Instant::now();
            for (o, &v) in out.iter_mut().zip(black_box(&values)) {
                *o = f(v);
            }
            black_box(&out);
            best = best.min(start.elapsed().as_secs_f64() * 1e9 / QUANTUM as f64);
        }
        best
    };
    println!("ns per value, best of {ROUNDS} blocks of {QUANTUM}:");
    println!(
        "  log2   fast {:5.2}  std {:5.2}",
        time(&fastmath::log2),
        time(&f32::log2)
    );
    println!(
        "  exp2   fast {:5.2}  std {:5.2}",
        time(&|x| fastmath::exp2(x - 0.5)),
        time(&|x| (x - 0.5).exp2())
    );
}
