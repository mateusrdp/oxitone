//! Parametric equalizer with an unlimited number of bands.

use oxitone_dsp::{Coefficients, ParametricSettings};

use crate::plugin::{BiquadPlugin, PluginInfo};

pub struct ParametricEq;

impl BiquadPlugin for ParametricEq {
    type Settings = ParametricSettings;
    /// The sample rate is all the design needs.
    type Designer = f64;

    fn clamped(settings: ParametricSettings) -> ParametricSettings {
        settings.clamped()
    }

    const INFO: PluginInfo = PluginInfo {
        id: "parametric_eq",
        name: "Parametric EQ",
        settings_version: 1,
        // Profiles carry the same curve for both EQs; the graphic one is
        // the one that runs unless the user switches (D63).
        bypassed_by_default: true,
    };

    fn designer(sample_rate: f64) -> f64 {
        sample_rate
    }

    fn stages(sample_rate: &f64, settings: &ParametricSettings) -> Vec<Coefficients> {
        settings.coefficients(*sample_rate)
    }
}
