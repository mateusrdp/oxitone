//! Limiter view: the ceiling over the meters, and under Advanced the
//! lookahead, release and true peak.

use oxitone_core::PluginSettings;
use oxitone_core::plugins::{
    Limiter, LimiterSettings, Lookahead, MAX_CEILING_DB, MAX_LIMITER_RELEASE_MS, MIN_CEILING_DB,
    MIN_LIMITER_RELEASE_MS,
};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use super::{Editor, PluginUi};
use crate::ui::history::Control;
use crate::ui::{LimiterUi, MainWindow};

pub struct LimiterView;

/// Edits one setting, held to its range, as one adjustable control.
fn adjust(editor: &Editor, name: &'static str, f: impl FnOnce(&mut LimiterSettings)) {
    editor.adjust::<LimiterSettings>(Control::new(name, 0), |s| {
        f(s);
        *s = s.clamped();
    });
}

fn label(lookahead: Lookahead) -> SharedString {
    match lookahead {
        Lookahead::Off => "Off (no latency)".into(),
        _ => slint::format!("{} ms", lookahead.millis()),
    }
}

impl PluginUi for LimiterView {
    fn id(&self) -> &'static str {
        Limiter::INFO.id
    }

    fn bind(&self, window: &MainWindow, editor: Editor) {
        let ui = window.global::<LimiterUi>();
        ui.set_lookaheads(ModelRc::new(VecModel::from_iter(Lookahead::ALL.map(label))));
        ui.set_min_ceiling(MIN_CEILING_DB as f32);
        ui.set_max_ceiling(MAX_CEILING_DB as f32);
        ui.set_min_release(MIN_LIMITER_RELEASE_MS as f32);
        ui.set_max_release(MAX_LIMITER_RELEASE_MS as f32);
        ui.on_set_ceiling({
            let editor = editor.clone();
            // Rounded to the slider step, so saved profiles stay readable.
            move |v| {
                adjust(&editor, "ceiling", |s| {
                    s.ceiling_db = (f64::from(v) * 10.0).round() / 10.0
                })
            }
        });
        ui.on_set_release({
            let editor = editor.clone();
            move |v| adjust(&editor, "release", |s| s.release_ms = f64::from(v).round())
        });
        ui.on_set_auto_release({
            let editor = editor.clone();
            move |on| editor.edit::<LimiterSettings>(|s| s.auto_release = on)
        });
        ui.on_set_lookahead({
            let editor = editor.clone();
            move |index| {
                let chosen = usize::try_from(index)
                    .ok()
                    .and_then(|i| Lookahead::ALL.get(i));
                if let Some(&lookahead) = chosen {
                    editor.edit_every_group::<LimiterSettings>(|s| s.lookahead = lookahead);
                }
            }
        });
        ui.on_set_true_peak({
            let editor = editor.clone();
            move |on| editor.edit::<LimiterSettings>(|s| s.true_peak = on)
        });
        ui.on_checkpoint(move || editor.checkpoint());
    }

    fn show(&self, window: &MainWindow, settings: &dyn PluginSettings) {
        let Some(s) = settings.as_any().downcast_ref::<LimiterSettings>() else {
            return;
        };
        let ui = window.global::<LimiterUi>();
        ui.set_ceiling(s.ceiling_db as f32);
        ui.set_release(s.release_ms as f32);
        ui.set_auto_release(s.auto_release);
        let index = Lookahead::ALL.iter().position(|&l| l == s.lookahead);
        ui.set_lookahead(index.unwrap_or_default() as i32);
        ui.set_true_peak(s.true_peak);
    }
}
