//! 32-band graphic equalizer.

use oxitone_dsp::{Coefficients, GraphicDesigner, GraphicSettings};

use crate::plugin::{BiquadPlugin, PluginInfo};

pub struct GraphicEq;

impl BiquadPlugin for GraphicEq {
    type Settings = GraphicSettings;
    // Holds the interaction matrix for the chain's sample rate.
    type Designer = GraphicDesigner;

    fn clamped(settings: GraphicSettings) -> GraphicSettings {
        settings.clamped()
    }

    const INFO: PluginInfo = PluginInfo {
        id: "graphic_eq",
        name: "Graphic EQ",
        settings_version: 1,
        bypassed_by_default: false,
    };

    fn designer(sample_rate: f64) -> GraphicDesigner {
        GraphicDesigner::new(sample_rate)
    }

    fn stages(designer: &GraphicDesigner, settings: &GraphicSettings) -> Vec<Coefficients> {
        designer.coefficients(settings)
    }
}
