//! What the user edits: each pipeline's profile, channel groups and undo
//! history, and which of them the window shows. Plain data without the window or
//! the engine, on the UI thread.

use std::sync::Arc;

use oxitone_core::groups::ALL;
use oxitone_core::{
    AppState, ChannelGroups, ChannelLayout, PipelineKind, Plugin, PluginSettings, Profile, Registry,
};
use oxitone_pw::Device;

use super::history::History;
use super::{DEFAULT_RATE, PipelineStart};

/// What the UI keeps per pipeline. The two never share state, so curves,
/// views and edits cannot mix their settings.
pub(super) struct PipelineModel {
    pub(super) kind: PipelineKind,
    /// For the plugins' defaults in this pipeline.
    pub(super) registry: Arc<Registry>,
    pub(super) profiles: Vec<String>,
    pub(super) profile_name: String,
    pub(super) profile: Profile,
    /// Layout of the current device; empty until the engine reports it.
    pub(super) layout: ChannelLayout,
    pub(super) groups: ChannelGroups,
    /// Index of the edited group in `groups`.
    pub(super) group: usize,
    pub(super) devices: Vec<Device>,
    pub(super) device_status: String,
    /// Catalogue index; `None` until a plugin is selected.
    pub(super) selected_plugin: Option<usize>,
    /// The pipeline's sample rate, for its curves.
    pub(super) rate: f64,
    /// Audio is flowing; meters animate only then.
    pub(super) streaming: bool,
    pub(super) history: History,
}

impl PipelineModel {
    pub(super) fn new(start: PipelineStart, registry: &Arc<Registry>, kind: PipelineKind) -> Self {
        let mut model = PipelineModel {
            kind,
            registry: registry.clone(),
            profiles: start.profiles,
            profile_name: start.profile_name,
            profile: start.profile,
            layout: ChannelLayout::default(),
            groups: ChannelGroups {
                keys: Vec::new(),
                channel_group: Vec::new(),
            },
            group: 0,
            devices: Vec::new(),
            device_status: String::new(),
            selected_plugin: None,
            rate: DEFAULT_RATE,
            streaming: false,
            history: History::default(),
        };
        model.select_first_enabled();
        model.regroup();
        model
    }

    /// What is known about the device. A pipeline that lost its last device is
    /// told so only by the list of devices.
    pub(super) fn status(&self) -> &str {
        match (self.devices.is_empty(), self.kind) {
            (false, _) => &self.device_status,
            (true, PipelineKind::Output) => "No output device",
            (true, PipelineKind::Input) => "No input device",
        }
    }

    pub(super) fn select_first_enabled(&mut self) {
        self.selected_plugin = first_enabled_plugin(&self.registry, &self.profile, self.kind);
    }

    pub(super) fn regroup(&mut self) {
        self.groups = if self.layout.is_empty() {
            ChannelGroups {
                keys: vec![ALL.to_owned()],
                channel_group: Vec::new(),
            }
        } else {
            ChannelGroups::new(self.profile.grouping(), &self.layout)
        };
        self.group = self.group.min(self.groups.keys.len() - 1);
    }

    /// Settings of `plugin` for group `group`, through the group fallbacks,
    /// or the plugin's defaults.
    pub(super) fn effective(&self, plugin: &dyn Plugin, group: usize) -> Box<dyn PluginSettings> {
        let resolved = if self.layout.is_empty() {
            self.profile.group_settings(plugin.info().id, ALL)
        } else {
            self.profile
                .resolve_groups(plugin, &self.groups, &self.layout)
                .get(group)
                .copied()
                .flatten()
        };
        resolved.map_or_else(
            || self.registry.default_settings(self.kind, plugin),
            |s| s.clone_box(),
        )
    }

    /// Settings of `plugin` for the edited group.
    pub(super) fn shown(&self, plugin: &dyn Plugin) -> Box<dyn PluginSettings> {
        self.effective(plugin, self.group)
    }
}

/// A pipeline and channel group that a plugin edit applies to.
#[derive(Debug, Clone, PartialEq)]
pub struct Target {
    pub(super) kind: PipelineKind,
    pub(super) group: String,
}

pub(super) struct Model {
    pub(super) state: AppState,
    /// The pipeline the window shows and edits.
    pub(super) tab: PipelineKind,
    pub(super) output: PipelineModel,
    pub(super) input: PipelineModel,
    pub(super) tray_host: bool,
    /// A tray host was on the bus at some point during this run.
    pub(super) tray_seen_this_run: bool,
}

impl Model {
    pub(super) fn pipeline(&self, kind: PipelineKind) -> &PipelineModel {
        match kind {
            PipelineKind::Output => &self.output,
            PipelineKind::Input => &self.input,
        }
    }

    pub(super) fn pipeline_mut(&mut self, kind: PipelineKind) -> &mut PipelineModel {
        match kind {
            PipelineKind::Output => &mut self.output,
            PipelineKind::Input => &mut self.input,
        }
    }

    pub(super) fn current(&self) -> &PipelineModel {
        self.pipeline(self.tab)
    }

    pub(super) fn current_mut(&mut self) -> &mut PipelineModel {
        self.pipeline_mut(self.tab)
    }

    /// The pipeline and group the window edits now.
    pub(super) fn target(&self) -> Target {
        let current = self.current();
        Target {
            kind: self.tab,
            group: current.groups.keys[current.group].clone(),
        }
    }
}

/// Catalogue index of the first enabled plugin in `profile`'s processing
/// order, which is selected until the user picks another.
pub(super) fn first_enabled_plugin(
    registry: &Registry,
    profile: &Profile,
    kind: PipelineKind,
) -> Option<usize> {
    profile
        .chain_order(registry, kind)
        .into_iter()
        .find(|&index| {
            registry
                .iter()
                .nth(index)
                .is_some_and(|plugin| !profile.is_bypassed(plugin))
        })
}

/// The pipeline and group index a target names; the shown group if `None`.
pub(super) fn resolve<'m>(
    model: &'m Model,
    target: Option<&Target>,
) -> Option<(&'m PipelineModel, usize)> {
    match target {
        None => Some((model.current(), model.current().group)),
        Some(target) => {
            let pipeline = model.pipeline(target.kind);
            let group = pipeline
                .groups
                .keys
                .iter()
                .position(|k| *k == target.group)?;
            Some((pipeline, group))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_enabled_plugin_in_chain_order_is_selected() {
        let registry = Registry::builtin();
        let kind = PipelineKind::Output;
        let order = registry.default_order(kind).to_vec();
        let id = |index| registry.iter().nth(index).unwrap().info().id;
        let mut profile = Profile::flat();
        for &index in &order {
            profile.set_bypassed(&registry, id(index), true).unwrap();
        }
        assert_eq!(first_enabled_plugin(&registry, &profile, kind), None);

        profile
            .set_bypassed(&registry, id(order[1]), false)
            .unwrap();
        profile
            .set_bypassed(&registry, id(order[2]), false)
            .unwrap();
        assert_eq!(
            first_enabled_plugin(&registry, &profile, kind),
            Some(order[1])
        );

        profile.move_plugin(&registry, kind, 2, 0);
        assert_eq!(
            first_enabled_plugin(&registry, &profile, kind),
            Some(order[2])
        );
    }
}
