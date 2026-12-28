//! Pure DSP for OxiTone: biquad design, a SIMD multichannel cascade, the
//! graphic and parametric equalizers, the dynamics core (detection, gain
//! computer, ballistics), auto gain, noise reduction, the visualizer's spectrum
//! and analytic response and loudness evaluation.
//!
//! Nothing here performs I/O. The `process` methods run on the audio thread and
//! never allocate, lock or block.

pub mod auto_gain;
pub mod bank;
pub mod bass;
pub mod biquad;
pub mod denoise;
pub mod denormals;
pub mod dynamics;
pub mod graphic;
pub mod guard;
mod linalg;
pub mod loudness;
pub mod noise;
pub mod parametric;
pub mod response;
pub mod spectrum;

pub use bank::{Bank, BankData};
pub use biquad::{BiquadSpec, Coefficients, FilterKind, db_to_linear};
pub use graphic::{GraphicDesigner, GraphicSettings};
pub use parametric::{ParametricBand, ParametricSettings};

/// Applies a linear gain to a stage list at no runtime cost: it is folded
/// into the first stage, or becomes a single gain stage if there is none.
pub fn fold_gain(mut stages: Vec<Coefficients>, linear: f64) -> Vec<Coefficients> {
    if linear != 1.0 {
        match stages.first_mut() {
            Some(first) => *first = first.scaled(linear),
            None => stages.push(Coefficients::gain(linear)),
        }
    }
    stages
}
