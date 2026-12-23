//! Limiter view: the ceiling over the meters, and under Advanced the
//! lookahead, release and true peak.

use oxitone_core::PluginSettings;
use oxitone_core::plugins::{
    Limiter, LimiterSettings, Lookahead, MAX_CEILING_DB, MAX_LIMITER_RELEASE_MS, MIN_CEILING_DB,
    MIN_LIMITER_RELEASE_MS,
};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use super::{Editor, PluginUi, chosen, position};
use crate::ui::{LimiterUi, MainWindow};

pub struct LimiterView;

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
        ui.on_set_ceiling(editor.slider("ceiling", 0.1, |s: &mut LimiterSettings, v| {
            s.ceiling_db = v
        }));
        ui.on_set_release(editor.slider("release", 1.0, |s: &mut LimiterSettings, v| {
            s.release_ms = v
        }));
        ui.on_set_auto_release({
            let editor = editor.clone();
            move |on| editor.edit::<LimiterSettings>(|s| s.auto_release = on)
        });
        ui.on_set_lookahead({
            let editor = editor.clone();
            move |index| {
                if let Some(lookahead) = chosen(&Lookahead::ALL, index) {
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
        ui.set_lookahead(position(&Lookahead::ALL, &s.lookahead));
        ui.set_true_peak(s.true_peak);
    }
}
