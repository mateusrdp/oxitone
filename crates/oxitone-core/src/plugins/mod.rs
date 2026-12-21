//! Built-in plugins. Adding one means implementing it in its own module,
//! registering it in [`register_builtin`] and placing it in each pipeline
//! that runs it, at its default position.

mod bass_enhancer;
mod graphic_eq;
#[cfg(any(test, feature = "test-plugins"))]
pub mod latency_probe;
mod parametric_eq;

pub use bass_enhancer::{
    BassEnhancer, BassProcessor, METER_BAND, METER_HARMONICS, REFERENCE_DBFS, compensation,
};
pub use graphic_eq::GraphicEq;
#[cfg(any(test, feature = "test-plugins"))]
pub use latency_probe::{LatencyProbe, LatencyProbeSettings};
pub use parametric_eq::ParametricEq;

use crate::plugin::{Biquad, BiquadPlugin, Registry};
use crate::store::PipelineKind;

pub fn register_builtin(registry: &mut Registry) {
    registry.register(Biquad::<GraphicEq>::new());
    registry.register(Biquad::<ParametricEq>::new());
    registry.register(BassEnhancer);
    // Default chain order per pipeline. The planned plugins slot in as in
    // `claude/plan-dynamics-and-voice.md`; the input chain will lead with
    // noise reduction and the gate.
    for kind in PipelineKind::ALL {
        registry.place(kind, GraphicEq::INFO.id);
        registry.place(kind, ParametricEq::INFO.id);
    }
    // Made for speakers; a microphone has no use for it.
    registry.place(PipelineKind::Output, BassEnhancer::INFO.id);
}

/// Registers the plugins that exist only to test the host (a delay that
/// reports its latency) and places them last in both pipelines.
#[cfg(any(test, feature = "test-plugins"))]
pub fn register_test_plugins(registry: &mut Registry) {
    registry.register(LatencyProbe);
    for kind in PipelineKind::ALL {
        registry.place(kind, LatencyProbe::INFO.id);
    }
}
