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
use crate::ui::{MainWindow, NoiseGateUi};

pub struct NoiseGateView;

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
        ui.on_set_threshold(editor.slider("threshold", 0.5, |s: &mut GateSettings, v| {
            s.threshold_db = v
        }));
        ui.on_set_hysteresis(editor.slider("hysteresis", 0.5, |s: &mut GateSettings, v| {
            s.hysteresis_db = v
        }));
        ui.on_set_attack(editor.slider("attack", 0.1, |s: &mut GateSettings, v| s.attack_ms = v));
        ui.on_set_hold(editor.slider("hold", 5.0, |s: &mut GateSettings, v| s.hold_ms = v));
        ui.on_set_release(
            editor.slider("release", 5.0, |s: &mut GateSettings, v| s.release_ms = v),
        );
        ui.on_set_range(editor.slider("range", 1.0, |s: &mut GateSettings, v| s.range_db = v));
        ui.on_set_sidechain(editor.slider("sidechain", 1.0, |s: &mut GateSettings, v| {
            s.sidechain_hz = v
        }));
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
