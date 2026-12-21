//! Processing time per quantum of the compressor.
//! Run with `cargo test --release -p oxitone-core --test compressor_timing -- --nocapture`.

use std::hint::black_box;
use std::time::Instant;

use oxitone_core::plugins::{Compressor, CompressorSettings, Detector};
use oxitone_core::{ChannelLayout, ChannelSettings, MeterWriter, Plugin, PluginSettings};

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
    let medium = CompressorSettings::default();
    let peak = CompressorSettings {
        detector: Detector::Peak,
        ..medium
    };
    // An amplitude of 0.5 is compressed all the time, 0.001 never.
    let cases = [
        ("compressing", 0.5, Some(medium)),
        ("under", 0.001, Some(medium)),
        ("peak", 0.5, Some(peak)),
        ("bypassed", 0.5, None),
    ];
    for (name, amplitude, settings) in cases {
        for layout in ["FL,FR", "FL,FR,FC,LFE,RL,RR,SL,SR"] {
            let layout = ChannelLayout::parse(layout);
            let channels = layout.channels();
            let channel_group = vec![0; channels];
            let refs: Vec<&dyn PluginSettings> =
                settings.iter().map(|s| s as &dyn PluginSettings).collect();
            let initial = if refs.is_empty() {
                ChannelSettings::Bypassed
            } else {
                ChannelSettings::Groups {
                    groups: &refs,
                    channel_group: &channel_group,
                }
            };
            let (mut processor, _control) =
                Compressor.instantiate(FS, &layout, initial, MeterWriter::detached());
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
                processor.process(black_box(&mut slices));
                best = best.min(start.elapsed().as_secs_f64() * 1e6);
            }
            println!(
                "{name:12} {channels} ch: best {best:6.2} µs, {:6.3}% of budget",
                best / budget_us * 100.0
            );
            assert!(best < budget_us);
        }
    }
}
