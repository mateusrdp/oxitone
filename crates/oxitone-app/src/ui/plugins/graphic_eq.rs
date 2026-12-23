//! Graphic EQ view: 32 sliders at the ISO centres, the preamp and the range.

use oxitone_core::BiquadPlugin;
use oxitone_core::PluginSettings;
use oxitone_core::plugins::GraphicEq;
use oxitone_dsp::GraphicSettings;
use oxitone_dsp::graphic::NOMINAL_CENTRES;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use super::{Editor, PluginUi, rounded};
use crate::ui::history::Control;
use crate::ui::{GraphicEqUi, MainWindow};

pub struct GraphicEqView;

/// A dragged slider moves continuously, and only the arrow keys go by the
/// slider's own step. A tenth keeps saved profiles readable.
const STEP_DB: f64 = 0.1;

fn label(freq: f64) -> SharedString {
    if freq >= 1000.0 {
        format!("{}k", freq / 1000.0).into()
    } else {
        format!("{freq}").into()
    }
}

impl PluginUi for GraphicEqView {
    fn id(&self) -> &'static str {
        GraphicEq::INFO.id
    }

    fn bind(&self, window: &MainWindow, editor: Editor) {
        let ui = window.global::<GraphicEqUi>();
        let labels: Vec<SharedString> = NOMINAL_CENTRES.iter().map(|&f| label(f)).collect();
        ui.set_labels(ModelRc::new(VecModel::from(labels)));
        let name = |&f: &f64| match f >= 1000.0 {
            true => slint::format!("{} kHz", f / 1000.0),
            false => slint::format!("{f} Hz"),
        };
        ui.set_names(ModelRc::new(VecModel::from_iter(
            NOMINAL_CENTRES.iter().map(name),
        )));
        ui.on_set_gain({
            let editor = editor.clone();
            move |band, gain| {
                editor.adjust::<GraphicSettings>(Control::new("gain", band), |s| {
                    if let Some(g) = s.gains_db.get_mut(band as usize) {
                        *g = rounded(gain, STEP_DB);
                    }
                });
            }
        });
        ui.on_set_preamp({
            let editor = editor.clone();
            move |preamp| {
                editor.adjust::<GraphicSettings>(Control::new("preamp", 0), |s| {
                    s.preamp_db = rounded(preamp, STEP_DB)
                })
            }
        });
        ui.on_set_range({
            let editor = editor.clone();
            move |range| {
                editor.edit::<GraphicSettings>(|s| {
                    s.range_db = f64::from(range);
                    let r = s.range_db;
                    s.gains_db.iter_mut().for_each(|g| *g = g.clamp(-r, r));
                });
                editor.refresh();
            }
        });
        ui.on_checkpoint({
            let editor = editor.clone();
            move || editor.checkpoint()
        });
        ui.on_flatten(move || {
            editor.edit::<GraphicSettings>(|s| s.gains_db = Default::default());
            editor.refresh();
        });
    }

    fn show(&self, window: &MainWindow, settings: &dyn PluginSettings) {
        let Some(s) = settings.as_any().downcast_ref::<GraphicSettings>() else {
            return;
        };
        let ui = window.global::<GraphicEqUi>();
        let gains: Vec<f32> = s.gains_db.iter().map(|&g| g as f32).collect();
        ui.set_gains(ModelRc::new(VecModel::from(gains)));
        ui.set_preamp(s.preamp_db as f32);
        ui.set_range(s.range_db.round() as i32);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso_labels() {
        let labels: Vec<_> = NOMINAL_CENTRES.iter().map(|&f| label(f)).collect();
        assert_eq!(labels[3], "31.5");
        assert_eq!(labels[18], "1k");
        assert_eq!(labels[19], "1.25k");
        assert_eq!(labels[23], "3.15k");
        assert_eq!(labels[29], "12.5k");
        assert_eq!(labels[31], "20k");
    }
}
