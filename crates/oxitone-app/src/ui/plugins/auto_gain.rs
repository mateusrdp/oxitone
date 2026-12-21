//! Auto gain view: target, max boost and speed over the loudness and gain
//! meters.

use oxitone_core::PluginSettings;
use oxitone_core::plugins::{AutoGain, AutoGainSettings, MAX_BOOST_DB, Speed, Target};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use super::{Editor, PluginUi};
use crate::ui::history::Control;
use crate::ui::{AutoGainUi, MainWindow};

pub struct AutoGainView;

fn target_label(target: Target) -> SharedString {
    let name = match target {
        Target::Quiet => "Quiet",
        Target::Voice => "Voice",
        Target::Normal => "Normal",
        Target::Loud => "Loud",
    };
    slint::format!("{name} ({} LUFS)", target.lufs())
}

fn speed_label(speed: Speed) -> SharedString {
    let name = match speed {
        Speed::Slow => "Slow",
        Speed::Normal => "Normal",
        Speed::Fast => "Fast",
    };
    slint::format!("{name} ({} dB/s)", speed.db_per_second())
}

/// The choice at a combo box index.
fn chosen<T: Copy>(all: &[T], index: i32) -> Option<T> {
    usize::try_from(index)
        .ok()
        .and_then(|i| all.get(i))
        .copied()
}

fn position<T: PartialEq>(all: &[T], value: T) -> i32 {
    all.iter().position(|v| *v == value).unwrap_or_default() as i32
}

impl PluginUi for AutoGainView {
    fn id(&self) -> &'static str {
        AutoGain::INFO.id
    }

    fn bind(&self, window: &MainWindow, editor: Editor) {
        let ui = window.global::<AutoGainUi>();
        ui.set_targets(ModelRc::new(VecModel::from_iter(
            Target::ALL.map(target_label),
        )));
        ui.set_speeds(ModelRc::new(VecModel::from_iter(
            Speed::ALL.map(speed_label),
        )));
        ui.set_max_boost_limit(MAX_BOOST_DB as f32);
        ui.on_set_target({
            let editor = editor.clone();
            move |index| {
                if let Some(target) = chosen(&Target::ALL, index) {
                    editor.edit::<AutoGainSettings>(|s| s.target = target);
                }
            }
        });
        ui.on_set_max_boost({
            let editor = editor.clone();
            move |v| {
                editor.adjust::<AutoGainSettings>(Control::new("max boost", 0), |s| {
                    s.max_boost_db = f64::from(v).round();
                    *s = s.clamped();
                });
            }
        });
        ui.on_set_speed({
            let editor = editor.clone();
            move |index| {
                if let Some(speed) = chosen(&Speed::ALL, index) {
                    editor.edit::<AutoGainSettings>(|s| s.speed = speed);
                }
            }
        });
        ui.on_checkpoint(move || editor.checkpoint());
    }

    fn show(&self, window: &MainWindow, settings: &dyn PluginSettings) {
        let Some(s) = settings.as_any().downcast_ref::<AutoGainSettings>() else {
            return;
        };
        let ui = window.global::<AutoGainUi>();
        ui.set_target(position(&Target::ALL, s.target));
        ui.set_max_boost(s.max_boost_db as f32);
        ui.set_speed(position(&Speed::ALL, s.speed));
    }
}
