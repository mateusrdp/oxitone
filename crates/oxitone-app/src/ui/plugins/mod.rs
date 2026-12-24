//! Plugin views. Each plugin's UI is a Slint view (`ui/plugins/<id>.slint`)
//! plus a [`PluginUi`] binding here. The host knows plugins only through
//! the registry and this trait: adding a plugin's UI means a view, its
//! binding module, and one line in [`all`].

mod auto_gain;
mod bass_enhancer;
mod compressor;
mod graphic_eq;
#[cfg(feature = "test-plugins")]
mod latency_probe;
mod limiter;
mod noise_gate;
mod noise_reduction;
mod parametric_eq;
pub mod recorder;
pub mod stem_removal;

use std::rc::{Rc, Weak};

use oxitone_core::PluginSettings;

use oxitone_core::plugins::{AutoGainSettings, CompressorSettings, GateSettings, LimiterSettings};
use oxitone_dsp::bass::BassSettings;

use super::history::Control;
use super::{App, MainWindow, Target};

/// Binding between a plugin's settings and its Slint view.
pub trait PluginUi {
    /// The plugin id this view belongs to.
    fn id(&self) -> &'static str;

    /// Connects the view's callbacks once, at start-up. Edits go through
    /// `editor`.
    fn bind(&self, window: &MainWindow, editor: Editor);

    /// Shows `settings` (the selected channel group's) in the view, after a
    /// profile, group or grouping change.
    fn show(&self, window: &MainWindow, settings: &dyn PluginSettings);

    /// Called after an edit with the new settings. Views whose controls
    /// already show the edited value need not do anything.
    fn edited(&self, window: &MainWindow, settings: &dyn PluginSettings) {
        let _ = (window, settings);
    }
}

/// Every plugin view, in any order.
pub fn all(
    stems: Rc<stem_removal::StemRemovalView>,
    recorder: Rc<recorder::RecorderView>,
) -> Vec<Box<dyn PluginUi>> {
    vec![
        Box::new(auto_gain::AutoGainView),
        Box::new(bass_enhancer::BassEnhancerView),
        Box::new(compressor::CompressorView::default()),
        Box::new(graphic_eq::GraphicEqView),
        Box::new(limiter::LimiterView),
        Box::new(noise_gate::NoiseGateView),
        Box::new(noise_reduction::NoiseReductionView),
        Box::new(parametric_eq::ParametricEqView::default()),
        Box::new(recorder),
        Box::new(stems),
        #[cfg(feature = "test-plugins")]
        Box::new(latency_probe::LatencyProbeView),
    ]
}

/// Settings that can be held to their ranges.
pub trait Ranged: PluginSettings {
    fn held(&self) -> Self;
}

macro_rules! ranged {
    ($($settings:ty),*) => {$(
        impl Ranged for $settings {
            fn held(&self) -> Self {
                self.clamped()
            }
        }
    )*};
}
ranged!(
    AutoGainSettings,
    BassSettings,
    CompressorSettings,
    GateSettings,
    LimiterSettings
);

/// Rounds to a multiple of `step`, so saved profiles stay readable.
fn rounded(value: f32, step: f64) -> f64 {
    let value = f64::from(value);
    if step < 1.0 {
        // Dividing by a whole number gives 0.3 where 3 * 0.1 does not.
        let per_unit = (1.0 / step).round();
        (value * per_unit).round() / per_unit
    } else {
        (value / step).round() * step
    }
}

/// The item that `index` of a choice stands for.
fn chosen<T: Copy>(all: &[T], index: i32) -> Option<T> {
    let index = usize::try_from(index).ok()?;
    all.get(index).copied()
}

/// Where a choice shows `value`.
fn position<T: PartialEq>(all: &[T], value: &T) -> i32 {
    all.iter().position(|v| v == value).unwrap_or_default() as i32
}

/// Runs a file dialog future on the UI event loop. rfd waits for the portal
/// or zenity on its own thread, so the UI stays responsive and the result is
/// applied on the UI thread.
fn spawn_dialog(dialog: impl std::future::Future<Output = ()> + 'static) {
    if let Err(e) = slint::spawn_local(dialog) {
        log::error!("cannot open a file dialog: {e}");
    }
}

/// Edits one plugin's settings in the shown pipeline and channel group.
/// Every edit is applied to the running chain, saved (debounced) and
/// redrawn.
#[derive(Clone)]
pub struct Editor {
    app: Weak<App>,
    plugin: usize,
    /// Fixed pipeline and group; `None` follows what the window shows.
    target: Option<Target>,
}

impl Editor {
    pub(super) fn new(app: Weak<App>, plugin: usize) -> Self {
        Editor {
            app,
            plugin,
            target: None,
        }
    }

    /// An editor fixed to the pipeline and group shown now, for edits that
    /// complete later (file dialogs): switching tabs or groups meanwhile
    /// must not send them elsewhere.
    pub fn pinned(&self) -> Self {
        Editor {
            target: self.app.upgrade().map(|app| app.target()),
            ..self.clone()
        }
    }

    /// Changes the settings in place. Nothing happens if `f` leaves them
    /// unchanged.
    pub fn edit<S: PluginSettings>(&self, f: impl FnOnce(&mut S)) {
        self.apply(None, f);
    }

    /// Like [`Editor::edit`], for a continuous adjustment of `control`:
    /// consecutive adjustments of one control are undone as one step.
    pub fn adjust<S: PluginSettings>(&self, control: Control, f: impl FnOnce(&mut S)) {
        self.apply(Some(control), f);
    }

    /// The handler of a slider: `set` gets the value rounded to `step`, and the
    /// settings are held to their ranges.
    pub fn slider<S: Ranged>(
        &self,
        name: &'static str,
        step: f64,
        set: impl Fn(&mut S, f64) + 'static,
    ) -> impl Fn(f32) + 'static {
        let editor = self.clone();
        move |value| {
            editor.adjust::<S>(Control::new(name, 0), |s| {
                set(s, rounded(value, step));
                *s = s.held();
            });
        }
    }

    /// Changes a setting that every channel group shares, as one undo step.
    pub fn edit_every_group<S: PluginSettings>(&self, f: impl Fn(&mut S)) {
        if let Some(app) = self.app.upgrade() {
            let kind = self.target.as_ref().map_or(app.tab(), |target| target.kind);
            app.edit_plugin_in_every_group(kind, self.plugin, &mut |settings| {
                if let Some(s) = settings.as_any_mut().downcast_mut::<S>() {
                    f(s);
                }
            });
        }
    }

    /// Makes the next adjustment start a new undo step, e.g. when a drag
    /// begins.
    pub fn checkpoint(&self) {
        if let Some(app) = self.app.upgrade() {
            app.checkpoint();
        }
    }

    fn apply<S: PluginSettings>(&self, control: Option<Control>, f: impl FnOnce(&mut S)) {
        if let Some(app) = self.app.upgrade() {
            let mut f = Some(f);
            app.edit_plugin(
                self.plugin,
                self.target.as_ref(),
                control,
                &mut |settings| {
                    if let (Some(s), Some(f)) =
                        (settings.as_any_mut().downcast_mut::<S>(), f.take())
                    {
                        f(s);
                    }
                },
            );
        }
    }

    /// The current settings.
    pub fn settings<S: PluginSettings + Clone + Default>(&self) -> S {
        self.app
            .upgrade()
            .and_then(|app| app.plugin_settings(self.plugin, self.target.as_ref()))
            .and_then(|settings| settings.as_any().downcast_ref::<S>().cloned())
            .unwrap_or_default()
    }

    /// Shows the current settings in the view again.
    pub fn refresh(&self) {
        if let Some(app) = self.app.upgrade() {
            app.show_plugin(self.plugin);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_round_to_their_step() {
        assert_eq!(rounded(0.4349, 0.01), 0.43);
        assert_eq!(rounded(0.31, 0.1), 0.3);
        assert_eq!(rounded(-3.26, 0.5), -3.5);
        assert_eq!(rounded(120.4, 1.0), 120.0);
        assert_eq!(rounded(103.0, 5.0), 105.0);
    }

    #[test]
    fn a_choice_outside_the_list_is_nothing() {
        assert_eq!(chosen(&['a', 'b'], 1), Some('b'));
        assert_eq!(chosen(&['a', 'b'], 2), None);
        assert_eq!(chosen(&['a', 'b'], -1), None);
        assert_eq!(position(&['a', 'b'], &'b'), 1);
    }
}
