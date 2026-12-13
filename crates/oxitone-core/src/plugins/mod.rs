//! Built-in plugins. Adding one means implementing it in its own module and
//! registering it in [`register_builtin`], in chain order.

mod graphic_eq;
mod parametric_eq;

pub use graphic_eq::GraphicEq;
pub use parametric_eq::ParametricEq;

use crate::plugin::{Biquad, Registry};

pub fn register_builtin(registry: &mut Registry) {
    registry.register(Biquad::<GraphicEq>::new());
    registry.register(Biquad::<ParametricEq>::new());
}
