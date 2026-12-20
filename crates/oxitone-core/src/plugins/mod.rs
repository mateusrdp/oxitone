//! Built-in plugins. Adding one means implementing it in its own module,
//! registering it in [`register_builtin`] and placing it in each pipeline
//! that runs it, at its default position.

mod graphic_eq;
mod parametric_eq;

pub use graphic_eq::GraphicEq;
pub use parametric_eq::ParametricEq;

use crate::plugin::{Biquad, BiquadPlugin, Registry};
use crate::store::PipelineKind;

pub fn register_builtin(registry: &mut Registry) {
    registry.register(Biquad::<GraphicEq>::new());
    registry.register(Biquad::<ParametricEq>::new());
    // Default chain order per pipeline. The planned plugins slot in as in
    // `claude/plan-dynamics-and-voice.md`; the input chain will lead with
    // noise reduction and the gate.
    for kind in PipelineKind::ALL {
        registry.place(kind, GraphicEq::INFO.id);
        registry.place(kind, ParametricEq::INFO.id);
    }
}
