//! Plugin views. Each plugin's UI is a Slint view (`ui/plugins/<id>.slint`)
//! plus a [`PluginUi`] binding here. The host knows plugins only through
//! the registry and this trait: adding a plugin's UI means a view, its
//! binding module, and one line in [`all`].

mod graphic_eq;
mod parametric_eq;

use std::rc::Weak;

use oxitone_core::PluginSettings;

use super::{App, MainWindow};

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
pub fn all() -> Vec<Box<dyn PluginUi>> {
    vec![
        Box::new(graphic_eq::GraphicEqView),
        Box::new(parametric_eq::ParametricEqView::default()),
    ]
}

/// Edits the selected channel group's settings of one plugin. Every edit
/// is applied to the running chain, saved (debounced) and redrawn.
#[derive(Clone)]
pub struct Editor {
    app: Weak<App>,
    plugin: usize,
}

impl Editor {
    pub(super) fn new(app: Weak<App>, plugin: usize) -> Self {
        Editor { app, plugin }
    }

    /// Changes the settings in place. Nothing happens if `f` leaves them
    /// unchanged.
    pub fn edit<S: PluginSettings>(&self, f: impl FnOnce(&mut S)) {
        if let Some(app) = self.app.upgrade() {
            let mut f = Some(f);
            app.edit_plugin(self.plugin, &mut |settings| {
                if let (Some(s), Some(f)) = (settings.as_any_mut().downcast_mut::<S>(), f.take()) {
                    f(s);
                }
            });
        }
    }

    /// The current settings.
    pub fn settings<S: PluginSettings + Clone + Default>(&self) -> S {
        self.app
            .upgrade()
            .and_then(|app| {
                app.plugin_settings(self.plugin)
                    .as_any()
                    .downcast_ref::<S>()
                    .cloned()
            })
            .unwrap_or_default()
    }

    /// Shows the current settings in the view again.
    pub fn refresh(&self) {
        if let Some(app) = self.app.upgrade() {
            app.show_plugin(self.plugin);
        }
    }
}
