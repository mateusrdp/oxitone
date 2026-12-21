//! Compressor view: Amount, the transfer curve with the live operating point,
//! the gain reduction, and under Advanced every parameter.

use std::cell::Cell;

use oxitone_core::PluginSettings;
use oxitone_core::plugins::{
    Amount, Compressor, CompressorSettings, Detector, MAX_COMPRESSOR_ATTACK_MS,
    MAX_COMPRESSOR_RELEASE_MS, MAX_COMPRESSOR_SIDECHAIN_HZ, MAX_COMPRESSOR_THRESHOLD_DB,
    MAX_KNEE_DB, MAX_MAKEUP_DB, MAX_RATIO, MIN_COMPRESSOR_ATTACK_MS, MIN_COMPRESSOR_RELEASE_MS,
    MIN_COMPRESSOR_SIDECHAIN_HZ, MIN_COMPRESSOR_THRESHOLD_DB, MIN_KNEE_DB, MIN_RATIO,
};
use oxitone_dsp::dynamics::Curve;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use super::{Editor, PluginUi};
use crate::ui::history::Control;
use crate::ui::{CompressorUi, MainWindow, transfer};

#[derive(Default)]
pub struct CompressorView {
    /// Curve, make-up and scale of the image shown, so that edits which do
    /// not move the curve draw nothing.
    drawn: Cell<Option<(Curve, f32, f32)>>,
}

/// Rounds to a multiple of `step`, so saved profiles stay readable.
fn rounded(value: f32, step: f64) -> f64 {
    (f64::from(value) / step).round() * step
}

/// Edits one setting, held to its range, as one adjustable control.
fn adjust(editor: &Editor, name: &'static str, f: impl FnOnce(&mut CompressorSettings)) {
    editor.adjust::<CompressorSettings>(Control::new(name, 0), |s| {
        f(s);
        *s = s.clamped();
    });
}

fn amount_label(amount: Amount) -> SharedString {
    match amount {
        Amount::Light => "Light".into(),
        Amount::Medium => "Medium".into(),
        Amount::Strong => "Strong".into(),
    }
}

fn detector_label(detector: Detector) -> SharedString {
    match detector {
        Detector::Rms => "RMS (loudness)".into(),
        Detector::Peak => "Peak".into(),
    }
}

/// The item `index` of a choice stands for.
fn chosen<T: Copy>(all: &[T], index: i32) -> Option<T> {
    usize::try_from(index)
        .ok()
        .and_then(|i| all.get(i))
        .copied()
}

impl CompressorView {
    /// What follows from the settings rather than being one of them.
    fn show_derived(&self, window: &MainWindow, s: &CompressorSettings) {
        let ui = window.global::<CompressorUi>();
        let amount = Amount::of(s).and_then(|a| Amount::ALL.iter().position(|&x| x == a));
        ui.set_amount(amount.map_or(-1, |i| i as i32));
        let makeup = s.makeup_gain_db();
        if s.auto_makeup {
            ui.set_makeup(makeup);
        }
        let shown = (s.curve(), makeup, window.window().scale_factor());
        if self.drawn.replace(Some(shown)) != Some(shown) {
            ui.set_curve(transfer::render(&shown.0, shown.1, shown.2));
        }
    }
}

impl PluginUi for CompressorView {
    fn id(&self) -> &'static str {
        Compressor::INFO.id
    }

    fn bind(&self, window: &MainWindow, editor: Editor) {
        let ui = window.global::<CompressorUi>();
        ui.set_amounts(ModelRc::new(VecModel::from_iter(
            Amount::ALL.map(amount_label),
        )));
        ui.set_detectors(ModelRc::new(VecModel::from_iter(
            Detector::ALL.map(detector_label),
        )));
        ui.set_min_threshold(MIN_COMPRESSOR_THRESHOLD_DB as f32);
        ui.set_max_threshold(MAX_COMPRESSOR_THRESHOLD_DB as f32);
        ui.set_min_ratio(MIN_RATIO as f32);
        ui.set_max_ratio(MAX_RATIO as f32);
        ui.set_min_knee(MIN_KNEE_DB as f32);
        ui.set_max_knee(MAX_KNEE_DB as f32);
        ui.set_min_attack(MIN_COMPRESSOR_ATTACK_MS as f32);
        ui.set_max_attack(MAX_COMPRESSOR_ATTACK_MS as f32);
        ui.set_min_release(MIN_COMPRESSOR_RELEASE_MS as f32);
        ui.set_max_release(MAX_COMPRESSOR_RELEASE_MS as f32);
        ui.set_min_sidechain(MIN_COMPRESSOR_SIDECHAIN_HZ as f32);
        ui.set_max_sidechain(MAX_COMPRESSOR_SIDECHAIN_HZ as f32);
        ui.set_max_makeup(MAX_MAKEUP_DB as f32);

        ui.on_set_amount({
            let editor = editor.clone();
            move |index| {
                if let Some(amount) = chosen(&Amount::ALL, index) {
                    editor.edit::<CompressorSettings>(|s| amount.apply(s));
                    // The sliders show the curve it set.
                    editor.refresh();
                }
            }
        });
        ui.on_set_threshold({
            let editor = editor.clone();
            move |v| adjust(&editor, "threshold", |s| s.threshold_db = rounded(v, 0.5))
        });
        ui.on_set_ratio({
            let editor = editor.clone();
            move |v| adjust(&editor, "ratio", |s| s.ratio = rounded(v, 0.1))
        });
        ui.on_set_knee({
            let editor = editor.clone();
            move |v| adjust(&editor, "knee", |s| s.knee_db = rounded(v, 0.5))
        });
        ui.on_set_attack({
            let editor = editor.clone();
            move |v| adjust(&editor, "attack", |s| s.attack_ms = rounded(v, 0.1))
        });
        ui.on_set_release({
            let editor = editor.clone();
            move |v| adjust(&editor, "release", |s| s.release_ms = rounded(v, 10.0))
        });
        ui.on_set_sidechain({
            let editor = editor.clone();
            move |v| adjust(&editor, "sidechain", |s| s.sidechain_hz = rounded(v, 1.0))
        });
        ui.on_set_makeup({
            let editor = editor.clone();
            move |v| adjust(&editor, "make-up", |s| s.makeup_db = rounded(v, 0.5))
        });
        ui.on_set_auto_makeup({
            let editor = editor.clone();
            move |on| {
                editor.edit::<CompressorSettings>(|s| {
                    // Turning it off keeps the level where it was.
                    if !on {
                        s.makeup_db = rounded(s.makeup_gain_db(), 0.5);
                        *s = s.clamped();
                    }
                    s.auto_makeup = on;
                });
                editor.refresh();
            }
        });
        ui.on_set_detector({
            let editor = editor.clone();
            move |index| {
                if let Some(detector) = chosen(&Detector::ALL, index) {
                    editor.edit::<CompressorSettings>(|s| s.detector = detector);
                }
            }
        });
        ui.on_checkpoint(move || editor.checkpoint());
    }

    fn show(&self, window: &MainWindow, settings: &dyn PluginSettings) {
        let Some(s) = settings.as_any().downcast_ref::<CompressorSettings>() else {
            return;
        };
        let ui = window.global::<CompressorUi>();
        ui.set_threshold(s.threshold_db as f32);
        ui.set_ratio(s.ratio as f32);
        ui.set_knee(s.knee_db as f32);
        ui.set_attack(s.attack_ms as f32);
        ui.set_release(s.release_ms as f32);
        ui.set_sidechain(s.sidechain_hz as f32);
        ui.set_makeup(s.makeup_gain_db());
        ui.set_auto_makeup(s.auto_makeup);
        let detector = Detector::ALL.iter().position(|&d| d == s.detector);
        ui.set_detector(detector.unwrap_or_default() as i32);
        self.show_derived(window, s);
    }

    fn edited(&self, window: &MainWindow, settings: &dyn PluginSettings) {
        if let Some(s) = settings.as_any().downcast_ref::<CompressorSettings>() {
            self.show_derived(window, s);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_choice_outside_the_list_is_nothing() {
        assert_eq!(chosen(&Amount::ALL, 2), Some(Amount::Strong));
        assert_eq!(chosen(&Amount::ALL, 3), None);
        assert_eq!(chosen(&Amount::ALL, -1), None);
    }
}
