//! Noise gate view: the threshold over the input level, and under Advanced
//! the hysteresis, attack, hold, release, range and sidechain high-pass.

use oxitone_core::PluginSettings;
use oxitone_core::plugins::{
    GateSettings, MAX_ATTACK_MS, MAX_HOLD_MS, MAX_HYSTERESIS_DB, MAX_RANGE_DB, MAX_RELEASE_MS,
    MAX_SIDECHAIN_HZ, MAX_THRESHOLD_DB, MIN_ATTACK_MS, MIN_HOLD_MS, MIN_HYSTERESIS_DB,
    MIN_RANGE_DB, MIN_RELEASE_MS, MIN_SIDECHAIN_HZ, MIN_THRESHOLD_DB, NoiseGate,
};
use slint::ComponentHandle;

use super::{Editor, PluginUi};
use crate::ui::history::Control;
use crate::ui::{MainWindow, NoiseGateUi};

pub struct NoiseGateView;

/// Rounds to a multiple of `step`, so saved profiles stay readable.
fn rounded(value: f32, step: f64) -> f64 {
    (f64::from(value) / step).round() * step
}

/// Edits one setting, held to its range, as one adjustable control.
fn adjust(editor: &Editor, name: &'static str, f: impl FnOnce(&mut GateSettings)) {
    editor.adjust::<GateSettings>(Control::new(name, 0), |s| {
        f(s);
        *s = s.clamped();
    });
}

impl PluginUi for NoiseGateView {
    fn id(&self) -> &'static str {
        NoiseGate::INFO.id
    }

    fn bind(&self, window: &MainWindow, editor: Editor) {
        let ui = window.global::<NoiseGateUi>();
        ui.set_min_threshold(MIN_THRESHOLD_DB as f32);
        ui.set_max_threshold(MAX_THRESHOLD_DB as f32);
        ui.set_min_hysteresis(MIN_HYSTERESIS_DB as f32);
        ui.set_max_hysteresis(MAX_HYSTERESIS_DB as f32);
        ui.set_min_attack(MIN_ATTACK_MS as f32);
        ui.set_max_attack(MAX_ATTACK_MS as f32);
        ui.set_min_hold(MIN_HOLD_MS as f32);
        ui.set_max_hold(MAX_HOLD_MS as f32);
        ui.set_min_release(MIN_RELEASE_MS as f32);
        ui.set_max_release(MAX_RELEASE_MS as f32);
        ui.set_min_range(MIN_RANGE_DB as f32);
        ui.set_max_range(MAX_RANGE_DB as f32);
        ui.set_min_sidechain(MIN_SIDECHAIN_HZ as f32);
        ui.set_max_sidechain(MAX_SIDECHAIN_HZ as f32);
        ui.on_set_threshold({
            let editor = editor.clone();
            move |v| adjust(&editor, "threshold", |s| s.threshold_db = rounded(v, 0.5))
        });
        ui.on_set_hysteresis({
            let editor = editor.clone();
            move |v| adjust(&editor, "hysteresis", |s| s.hysteresis_db = rounded(v, 0.5))
        });
        ui.on_set_attack({
            let editor = editor.clone();
            move |v| adjust(&editor, "attack", |s| s.attack_ms = rounded(v, 0.1))
        });
        ui.on_set_hold({
            let editor = editor.clone();
            move |v| adjust(&editor, "hold", |s| s.hold_ms = rounded(v, 5.0))
        });
        ui.on_set_release({
            let editor = editor.clone();
            move |v| adjust(&editor, "release", |s| s.release_ms = rounded(v, 5.0))
        });
        ui.on_set_range({
            let editor = editor.clone();
            move |v| adjust(&editor, "range", |s| s.range_db = rounded(v, 1.0))
        });
        ui.on_set_sidechain({
            let editor = editor.clone();
            move |v| adjust(&editor, "sidechain", |s| s.sidechain_hz = rounded(v, 1.0))
        });
        ui.on_checkpoint(move || editor.checkpoint());
    }

    fn show(&self, window: &MainWindow, settings: &dyn PluginSettings) {
        let Some(s) = settings.as_any().downcast_ref::<GateSettings>() else {
            return;
        };
        let ui = window.global::<NoiseGateUi>();
        ui.set_threshold(s.threshold_db as f32);
        ui.set_hysteresis(s.hysteresis_db as f32);
        ui.set_attack(s.attack_ms as f32);
        ui.set_hold(s.hold_ms as f32);
        ui.set_release(s.release_ms as f32);
        ui.set_range(s.range_db as f32);
        ui.set_sidechain(s.sidechain_hz as f32);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_round_to_their_step() {
        assert_eq!(rounded(-40.26, 0.5), -40.5);
        assert_eq!(rounded(2.04, 0.1), 2.0);
        assert_eq!(rounded(103.0, 5.0), 105.0);
    }
}
