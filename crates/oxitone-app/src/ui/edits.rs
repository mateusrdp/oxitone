//! Changes of a plugin's settings, by its view: into the profile, the running
//! chain, the saved file and the undo history.

use oxitone_core::{PipelineKind, PluginSettings};

use super::App;
use super::history::{Control, EditKey};
use super::state::{Target, resolve};

impl App {
    /// The pipeline and group the window edits now.
    pub(super) fn target(&self) -> Target {
        self.model.borrow().target()
    }

    /// Settings of plugin `index` for `target` (the shown group if `None`),
    /// or `None` if the target's group no longer exists.
    pub(super) fn plugin_settings(
        &self,
        index: usize,
        target: Option<&Target>,
    ) -> Option<Box<dyn PluginSettings>> {
        let plugin = self.plugin(index)?;
        let model = self.model.borrow();
        let (pipeline, group) = resolve(&model, target)?;
        Some(pipeline.effective(plugin, group))
    }

    /// Applies an edit to plugin `index` in `target` (the shown group if
    /// `None`): updates the profile, the running chain and the saved file,
    /// and the curve and view if the window shows that group.
    /// `control` names the control that a continuous adjustment (drag,
    /// scroll, pinch) changes, so that it is undone as one step.
    pub(super) fn edit_plugin(
        &self,
        index: usize,
        target: Option<&Target>,
        control: Option<Control>,
        f: &mut dyn FnMut(&mut dyn PluginSettings),
    ) {
        let Some(plugin) = self.plugin(index) else {
            return;
        };
        let (kind, settings, shown) = {
            let mut model = self.model.borrow_mut();
            let current = model.target();
            let target = target.unwrap_or(&current).clone();
            let Some((pipeline, group)) = resolve(&model, Some(&target)) else {
                log::warn!("dropped an edit for a group that no longer exists");
                return;
            };
            let previous = pipeline.effective(plugin, group);
            let mut edited = previous.clone();
            f(edited.as_mut());
            if edited == previous {
                return;
            }
            let key = control.map(|control| EditKey {
                plugin: index,
                target: target.clone(),
                control,
            });
            let pipeline = model.pipeline_mut(target.kind);
            let before =
                (!pipeline.history.extends(key.as_ref())).then(|| pipeline.profile.clone());
            let result = pipeline.profile.set_group_settings(
                &self.registry,
                plugin.info().id,
                &target.group,
                edited.clone(),
            );
            if let Err(e) = result {
                log::error!("cannot edit {}: {e}", plugin.info().id);
                return;
            }
            if let Some(before) = before {
                pipeline.history.push(before, key);
            }
            (target.kind, edited, target == current)
        };
        self.commit_profile(kind);
        if shown {
            self.curves.borrow_mut().update(index, settings.as_ref());
            self.render_curves();
            if let Some(Some(view)) = self.views.get(index) {
                self.with_window(|window| view.edited(window, settings.as_ref()));
            }
        }
    }

    /// Applies an edit to plugin `index` in every channel group of pipeline
    /// `kind`, as one undo step: for a setting the whole plugin shares.
    pub(super) fn edit_plugin_in_every_group(
        &self,
        kind: PipelineKind,
        index: usize,
        f: &mut dyn FnMut(&mut dyn PluginSettings),
    ) {
        let Some(plugin) = self.plugin(index) else {
            return;
        };
        let settings = {
            let mut model = self.model.borrow_mut();
            let pipeline = model.pipeline_mut(kind);
            // All read before any is written: groups can fall back to one
            // another.
            let mut edits = Vec::new();
            for (group, key) in pipeline.groups.keys.iter().enumerate() {
                let mut settings = pipeline.effective(plugin, group);
                let previous = settings.clone();
                f(settings.as_mut());
                if settings != previous {
                    edits.push((key.clone(), settings));
                }
            }
            if edits.is_empty() {
                return;
            }
            pipeline.history.push(pipeline.profile.clone(), None);
            for (key, settings) in edits {
                let result = pipeline.profile.set_group_settings(
                    &self.registry,
                    plugin.info().id,
                    &key,
                    settings,
                );
                if let Err(e) = result {
                    log::error!("cannot edit {}: {e}", plugin.info().id);
                }
            }
            pipeline.shown(plugin)
        };
        self.commit_profile(kind);
        if let Some(Some(view)) = self.views.get(index) {
            self.with_tab(kind, |window| view.edited(window, settings.as_ref()));
        }
    }
}
