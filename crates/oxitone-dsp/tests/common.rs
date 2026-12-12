//! Shared fixtures: a realistic 32 graphic + 32 parametric band chain.

use oxitone_dsp::{
    BankData, FilterKind, GraphicDesigner, GraphicSettings, ParametricBand, ParametricSettings,
};

pub const FS: f64 = 48_000.0;

/// Graphic and parametric bank states with every band active and slightly
/// different settings per channel (as with split channel groups).
pub fn full_chain(channels: usize) -> (BankData, BankData) {
    let designer = GraphicDesigner::new(FS);
    let graphic: Vec<_> = (0..channels)
        .map(|c| {
            let mut s = GraphicSettings::default();
            for (i, g) in s.gains_db.iter_mut().enumerate() {
                *g = ((i + c) % 7) as f64 - 3.0 + 0.5;
            }
            designer.coefficients(&s)
        })
        .collect();
    let parametric: Vec<_> = (0..channels)
        .map(|c| {
            let bands = (0..32)
                .map(|i| {
                    let freq = 20.0 * 1.24f64.powi(i) * (1.0 + c as f64 * 0.01);
                    ParametricBand::new(FilterKind::Bell, freq, 3.0, 1.4)
                })
                .collect();
            ParametricSettings {
                bands,
                preamp_db: -3.0,
            }
            .coefficients(FS)
        })
        .collect();
    (BankData::new(&graphic), BankData::new(&parametric))
}

pub fn buffers(channels: usize, frames: usize) -> Vec<Vec<f32>> {
    (0..channels)
        .map(|c| {
            (0..frames)
                .map(|n| ((n * (c + 3)) as f32 * 0.01).sin() * 0.5)
                .collect()
        })
        .collect()
}
