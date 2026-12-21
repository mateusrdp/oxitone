//! Noise reduction view: Strength and the voice-activity meter.

use oxitone_core::PluginSettings;
use oxitone_core::plugins::{NoiseReduction, NoiseReductionSettings};
use slint::ComponentHandle;

use super::{Editor, PluginUi};
use crate::ui::history::Control;
use crate::ui::{MainWindow, NoiseReductionUi};

pub struct NoiseReductionView;

impl PluginUi for NoiseReductionView {
    fn id(&self) -> &'static str {
        NoiseReduction::INFO.id
    }

    fn bind(&self, window: &MainWindow, editor: Editor) {
        let ui = window.global::<NoiseReductionUi>();
        ui.on_set_strength({
            let editor = editor.clone();
            move |percent| {
                editor.adjust::<NoiseReductionSettings>(Control::new("strength", 0), |s| {
                    s.strength = f64::from(percent).round() / 100.0;
                    *s = s.clamped();
                });
            }
        });
        ui.on_checkpoint(move || editor.checkpoint());
    }

    fn show(&self, window: &MainWindow, settings: &dyn PluginSettings) {
        if let Some(s) = settings.as_any().downcast_ref::<NoiseReductionSettings>() {
            let ui = window.global::<NoiseReductionUi>();
            ui.set_strength(100.0 * s.strength as f32);
        }
    }
}
