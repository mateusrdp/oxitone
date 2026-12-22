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
pub mod stem_removal;

use std::rc::{Rc, Weak};

use oxitone_core::PluginSettings;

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
pub fn all(stems: Rc<stem_removal::StemRemovalView>) -> Vec<Box<dyn PluginUi>> {
    vec![
        Box::new(auto_gain::AutoGainView),
        Box::new(bass_enhancer::BassEnhancerView),
        Box::new(compressor::CompressorView::default()),
        Box::new(graphic_eq::GraphicEqView),
        Box::new(limiter::LimiterView),
        Box::new(noise_gate::NoiseGateView),
        Box::new(noise_reduction::NoiseReductionView),
        Box::new(parametric_eq::ParametricEqView::default()),
        Box::new(stems),
        #[cfg(feature = "test-plugins")]
        Box::new(latency_probe::LatencyProbeView),
    ]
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

    /// Changes a setting that every channel group shares, as one undo step.
    pub fn edit_every_group<S: PluginSettings>(&self, f: impl Fn(&mut S)) {
        if let Some(app) = self.app.upgrade() {
            let kind = app.tab();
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
