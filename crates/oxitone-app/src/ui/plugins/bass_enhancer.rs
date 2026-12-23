//! Bass enhancer view: Amount, and under Advanced the scope, floor,
//! harmonic balance and drive, with the band view and the meter strips.

use oxitone_core::PluginSettings;
use oxitone_core::plugins::BassEnhancer;
use oxitone_dsp::bass::{
    BassSettings, MAX_DRIVE_DB, MAX_FLOOR_HZ, MAX_SCOPE_HZ, MIN_DRIVE_DB, MIN_FLOOR_HZ,
    MIN_SCOPE_HZ,
};
use slint::ComponentHandle;

use super::{Editor, PluginUi};
use crate::ui::{BassEnhancerUi, MainWindow};

pub struct BassEnhancerView;

impl PluginUi for BassEnhancerView {
    fn id(&self) -> &'static str {
        BassEnhancer::INFO.id
    }

    fn bind(&self, window: &MainWindow, editor: Editor) {
        let ui = window.global::<BassEnhancerUi>();
        ui.set_min_scope(MIN_SCOPE_HZ as f32);
        ui.set_max_scope(MAX_SCOPE_HZ as f32);
        ui.set_min_floor(MIN_FLOOR_HZ as f32);
        ui.set_max_floor(MAX_FLOOR_HZ as f32);
        ui.set_min_drive(MIN_DRIVE_DB as f32);
        ui.set_max_drive(MAX_DRIVE_DB as f32);
        ui.on_set_amount(editor.slider("amount", 0.01, |s: &mut BassSettings, v| s.amount = v));
        ui.on_set_scope({
            let editor = editor.clone();
            let set = editor.slider("scope", 1.0, |s: &mut BassSettings, v| s.scope_hz = v);
            move |v| {
                let floor = editor.settings::<BassSettings>().floor_hz;
                set(v);
                // A lower scope can pull the floor down with it.
                if editor.settings::<BassSettings>().floor_hz != floor {
                    editor.refresh();
                }
            }
        });
        ui.on_set_floor(editor.slider("floor", 1.0, |s: &mut BassSettings, v| s.floor_hz = v));
        ui.on_set_harmonics(
            editor.slider("harmonics", 0.01, |s: &mut BassSettings, v| s.harmonics = v),
        );
        ui.on_set_drive(editor.slider("drive", 0.5, |s: &mut BassSettings, v| s.drive_db = v));
        ui.on_checkpoint(move || editor.checkpoint());
    }

    fn show(&self, window: &MainWindow, settings: &dyn PluginSettings) {
        let Some(s) = settings.as_any().downcast_ref::<BassSettings>() else {
            return;
        };
        let ui = window.global::<BassEnhancerUi>();
        ui.set_amount(s.amount as f32);
        ui.set_scope(s.scope_hz as f32);
        ui.set_floor(s.floor_hz as f32);
        ui.set_harmonics(s.harmonics as f32);
        ui.set_drive(s.drive_db as f32);
    }
}
