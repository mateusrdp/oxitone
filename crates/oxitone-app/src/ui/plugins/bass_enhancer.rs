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
use crate::ui::history::Control;
use crate::ui::{BassEnhancerUi, MainWindow};

pub struct BassEnhancerView;

/// Rounds to a multiple of `step`, so saved profiles stay readable.
fn rounded(value: f32, step: f64) -> f64 {
    (f64::from(value) / step).round() * step
}

/// Edits one setting, held to its range, as one adjustable control.
fn adjust(editor: &Editor, name: &'static str, f: impl FnOnce(&mut BassSettings)) {
    editor.adjust::<BassSettings>(Control::new(name, 0), |s| {
        f(s);
        *s = s.clamped();
    });
}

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
        ui.on_set_amount({
            let editor = editor.clone();
            move |v| adjust(&editor, "amount", |s| s.amount = rounded(v, 0.01))
        });
        ui.on_set_scope({
            let editor = editor.clone();
            move |v| {
                let floor = editor.settings::<BassSettings>().floor_hz;
                adjust(&editor, "scope", |s| s.scope_hz = rounded(v, 1.0));
                // A lower scope can pull the floor down with it.
                if editor.settings::<BassSettings>().floor_hz != floor {
                    editor.refresh();
                }
            }
        });
        ui.on_set_floor({
            let editor = editor.clone();
            move |v| adjust(&editor, "floor", |s| s.floor_hz = rounded(v, 1.0))
        });
        ui.on_set_harmonics({
            let editor = editor.clone();
            move |v| adjust(&editor, "harmonics", |s| s.harmonics = rounded(v, 0.01))
        });
        ui.on_set_drive({
            let editor = editor.clone();
            move |v| adjust(&editor, "drive", |s| s.drive_db = rounded(v, 0.5))
        });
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_round_to_their_step() {
        assert_eq!(rounded(0.4349, 0.01), 0.43);
        assert_eq!(rounded(120.4, 1.0), 120.0);
        assert_eq!(rounded(-3.26, 0.5), -3.5);
    }
}
