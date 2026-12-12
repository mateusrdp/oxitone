//! Processing time per quantum for the full 32 + 32 band chain.
//! Run with `cargo test --release -p oxitone-dsp --test quantum_timing -- --nocapture`.

mod common;

use std::time::Instant;

use oxitone_dsp::Bank;

const QUANTUM: usize = 1024;
const ROUNDS: usize = 2000;

#[test]
#[cfg_attr(
    debug_assertions,
    ignore = "timing is only meaningful in release builds"
)]
fn time_per_quantum() {
    let budget_us = QUANTUM as f64 / common::FS * 1e6;
    println!(
        "quantum {QUANTUM} frames @ {} Hz, budget {budget_us:.0} µs",
        common::FS
    );
    for channels in [2, 6, 8, 32] {
        let (graphic, parametric) = common::full_chain(channels);
        let mut banks = [
            Bank::new(Box::new(graphic), common::FS),
            Bank::new(Box::new(parametric), common::FS),
        ];
        let mut data = common::buffers(channels, QUANTUM);
        let mut slices: Vec<&mut [f32]> = data.iter_mut().map(|b| b.as_mut_slice()).collect();
        oxitone_dsp::denormals::enable_flush_to_zero();

        let mut best = f64::MAX;
        let mut total = 0.0;
        for _ in 0..ROUNDS {
            let start = Instant::now();
            for bank in &mut banks {
                bank.process(&mut slices);
            }
            let us = start.elapsed().as_secs_f64() * 1e6;
            best = best.min(us);
            total += us;
        }
        let mean = total / ROUNDS as f64;
        println!(
            "{channels:2} ch: mean {mean:7.1} µs, best {best:7.1} µs, {:5.2}% of budget",
            mean / budget_us * 100.0
        );
        assert!(
            mean < budget_us,
            "{channels} channels exceed the real-time budget"
        );
    }
}
