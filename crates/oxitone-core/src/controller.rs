//! Control side of one pipeline's chain: builds chains for a stream format
//! from the registry and the active profile, and keeps them in sync with
//! profile changes.

use std::sync::Arc;

use crate::groups::ChannelGroups;
use crate::layout::ChannelLayout;
use crate::plugin::{ChannelSettings, Plugin, PluginControl, PluginSettings, Registry};
use crate::processor::{Chain, Processor};
use crate::profile::Profile;

pub struct ChainController {
    registry: Arc<Registry>,
    /// Each registered plugin's defaults, used by groups without settings.
    defaults: Vec<Box<dyn PluginSettings>>,
    profile: Profile,
    active: Option<Active>,
}

/// The chain most recently built.
struct Active {
    layout: ChannelLayout,
    groups: ChannelGroups,
    /// Per registered plugin, in chain order.
    plugins: Vec<ActivePlugin>,
}

struct ActivePlugin {
    control: Box<dyn PluginControl>,
    /// Settings per group last handed over; `None` when bypassed.
    applied: Option<Vec<Box<dyn PluginSettings>>>,
}

impl ChainController {
    pub fn new(registry: Arc<Registry>, profile: Profile) -> Self {
        let defaults = registry.iter().map(|p| p.default_settings()).collect();
        ChainController {
            registry,
            defaults,
            profile,
            active: None,
        }
    }

    pub fn profile(&self) -> &Profile {
        &self.profile
    }

    /// Builds a chain for a stream format, already in the profile's state.
    /// Controls of a previously built chain are released.
    pub fn build(
        &mut self,
        sample_rate: f64,
        max_frames: usize,
        layout: &ChannelLayout,
    ) -> Box<Chain> {
        let groups = ChannelGroups::new(self.profile.grouping(), layout);
        let mut processors: Vec<Box<dyn Processor>> = Vec::new();
        let mut plugins = Vec::new();
        for (plugin, default) in self.registry.iter().zip(&self.defaults) {
            let settings = effective(&self.profile, plugin, default.as_ref(), &groups, layout);
            let (processor, control) = plugin.instantiate(
                sample_rate,
                layout,
                channel_settings(settings.as_deref(), &groups),
            );
            processors.push(processor);
            plugins.push(ActivePlugin {
                control,
                applied: settings.map(|s| s.iter().map(|g| g.clone_box()).collect()),
            });
        }
        self.active = Some(Active {
            layout: layout.clone(),
            groups,
            plugins,
        });
        Box::new(Chain::new(
            sample_rate,
            max_frames,
            layout.clone(),
            processors,
        ))
    }

    /// Replaces the profile and hands new state to every plugin whose
    /// effective settings changed; the audio thread crossfades to it.
    pub fn set_profile(&mut self, profile: Profile) {
        self.profile = profile;
        let Some(active) = self.active.as_mut() else {
            return;
        };
        let groups = ChannelGroups::new(self.profile.grouping(), &active.layout);
        let regrouped = groups != active.groups;
        for ((plugin, default), slot) in self
            .registry
            .iter()
            .zip(&self.defaults)
            .zip(&mut active.plugins)
        {
            let settings = effective(
                &self.profile,
                plugin,
                default.as_ref(),
                &groups,
                &active.layout,
            );
            if !regrouped && same(slot.applied.as_deref(), settings.as_deref()) {
                continue;
            }
            slot.control
                .apply(channel_settings(settings.as_deref(), &groups));
            slot.applied = settings.map(|s| s.iter().map(|g| g.clone_box()).collect());
        }
        active.groups = groups;
    }
}

/// The settings of each group, defaults filled in; `None` when bypassed.
fn effective<'a>(
    profile: &'a Profile,
    plugin: &dyn Plugin,
    default: &'a dyn PluginSettings,
    groups: &ChannelGroups,
    layout: &ChannelLayout,
) -> Option<Vec<&'a dyn PluginSettings>> {
    if profile.is_bypassed(plugin.info().id) {
        return None;
    }
    let resolved = profile.resolve_groups(plugin, groups, layout);
    Some(resolved.into_iter().map(|s| s.unwrap_or(default)).collect())
}

fn channel_settings<'a>(
    settings: Option<&'a [&'a dyn PluginSettings]>,
    groups: &'a ChannelGroups,
) -> ChannelSettings<'a> {
    match settings {
        None => ChannelSettings::Bypassed,
        Some(groups_settings) => ChannelSettings::Groups {
            groups: groups_settings,
            channel_group: &groups.channel_group,
        },
    }
}

fn same(applied: Option<&[Box<dyn PluginSettings>]>, next: Option<&[&dyn PluginSettings]>) -> bool {
    match (applied, next) {
        (None, None) => true,
        (Some(a), Some(b)) => a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.eq_dyn(*b)),
        _ => false,
    }
}
