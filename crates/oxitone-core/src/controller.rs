//! Control side of one pipeline's chain: builds chains for a stream format
//! from the registry and the active profile, and keeps them in sync with
//! profile changes.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use crate::groups::ChannelGroups;
use crate::layout::ChannelLayout;
use crate::meters::Meters;
use crate::plugin::{ChannelSettings, Plugin, PluginControl, PluginSettings, Registry};
use crate::processor::{Chain, GainProcessor, Processor};
use crate::profile::Profile;
use crate::store::PipelineKind;

pub struct ChainController {
    registry: Arc<Registry>,
    /// The pipeline whose plugin set and default order the chain follows.
    kind: PipelineKind,
    /// Where the chain's processors publish what the UI shows.
    meters: Arc<Meters>,
    /// Each registered plugin's defaults in this pipeline, used by groups
    /// without settings.
    defaults: Vec<Box<dyn PluginSettings>>,
    profile: Profile,
    active: Option<Active>,
    /// Linear gain applied after the plugins, as `f32` bits. Shared with
    /// every chain built, so it also reaches chains built later.
    output_gain: Arc<AtomicU32>,
    source_volume: f32,
}

/// The chain most recently built.
struct Active {
    sample_rate: f64,
    max_frames: usize,
    layout: ChannelLayout,
    groups: ChannelGroups,
    /// Registry indices in the chain's order.
    order: Vec<usize>,
    /// Per plugin, in chain order.
    plugins: Vec<ActivePlugin>,
}

struct ActivePlugin {
    control: Box<dyn PluginControl>,
    /// Settings per group last handed over; `None` when bypassed.
    applied: Option<Vec<Box<dyn PluginSettings>>>,
}

impl ChainController {
    pub fn new(
        registry: Arc<Registry>,
        kind: PipelineKind,
        meters: Arc<Meters>,
        profile: Profile,
    ) -> Self {
        let defaults = registry
            .iter()
            .map(|p| registry.default_settings(kind, p))
            .collect();
        ChainController {
            registry,
            kind,
            meters,
            defaults,
            profile,
            active: None,
            output_gain: Arc::new(AtomicU32::new(1.0f32.to_bits())),
            source_volume: 1.0,
        }
    }

    /// Sets the gain applied after the plugins; the audio thread ramps to it
    /// over one block. Unlike a profile change it needs no rebuild.
    pub fn set_output_gain(&self, linear: f32) {
        self.output_gain.store(linear.to_bits(), Ordering::Relaxed);
    }

    /// Sets the volume applied ahead of the chain, which plugins that judge
    /// the level take back out. It reaches the running chain and later ones.
    pub fn set_source_volume(&mut self, linear: f32) {
        self.source_volume = linear;
        for slot in self.active.iter_mut().flat_map(|a| &mut a.plugins) {
            slot.control.set_source_volume(linear);
        }
    }

    /// Frames of delay the chain adds once the audio thread has taken
    /// everything handed over so far; zero before a chain is built. The
    /// pipeline compares it with what the filter announces after each
    /// build and profile change, so it is read only on events.
    pub fn latency(&self) -> usize {
        self.active
            .as_ref()
            .map_or(0, |a| a.plugins.iter().map(|p| p.control.latency()).sum())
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
        let order = self.profile.chain_order(&self.registry, self.kind);
        let mut processors: Vec<Box<dyn Processor>> = Vec::with_capacity(order.len() + 1);
        let mut plugins = Vec::with_capacity(order.len());
        for &index in &order {
            let plugin = self.plugin(index);
            let default = self.defaults[index].as_ref();
            let settings = effective(&self.profile, plugin, default, &groups, layout);
            let (processor, mut control) = plugin.instantiate(
                sample_rate,
                layout,
                channel_settings(settings.as_deref(), &groups),
                self.meters.writer(index),
            );
            control.set_source_volume(self.source_volume);
            processors.push(processor);
            plugins.push(ActivePlugin {
                control,
                applied: settings.map(|s| s.iter().map(|g| g.clone_box()).collect()),
            });
        }
        processors.push(Box::new(GainProcessor::new(self.output_gain.clone())));
        self.active = Some(Active {
            sample_rate,
            max_frames,
            layout: layout.clone(),
            groups,
            order,
            plugins,
        });
        Box::new(Chain::new(
            sample_rate,
            max_frames,
            layout.clone(),
            processors,
        ))
    }

    /// Lets go of the chain built last, once it no longer runs and none
    /// follows, so that plugins can free what they keep between chains.
    pub fn release(&mut self) {
        self.active = None;
    }

    /// Replaces the profile and hands new state to every plugin whose
    /// effective settings changed; the audio thread crossfades to it.
    ///
    /// If the plugin order changed, returns a new chain in that order, to be
    /// sent to the audio thread, where it crossfades from the running one.
    #[must_use = "a reordered chain must be sent to the audio thread"]
    pub fn set_profile(&mut self, profile: Profile) -> Option<Box<Chain>> {
        self.profile = profile;
        let active = self.active.as_ref()?;
        if self.profile.chain_order(&self.registry, self.kind) != active.order {
            let (sample_rate, max_frames, layout) =
                (active.sample_rate, active.max_frames, active.layout.clone());
            let chain = self.build(sample_rate, max_frames, &layout);
            return Some(Box::new((*chain).with_fade_in(max_frames)));
        }
        let active = self.active.as_mut()?;
        let groups = ChannelGroups::new(self.profile.grouping(), &active.layout);
        let regrouped = groups != active.groups;
        for (&index, slot) in active.order.iter().zip(&mut active.plugins) {
            let plugin = self
                .registry
                .iter()
                .nth(index)
                .expect("order holds registry indices");
            let settings = effective(
                &self.profile,
                plugin,
                self.defaults[index].as_ref(),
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
        None
    }

    fn plugin(&self, index: usize) -> &dyn Plugin {
        self.registry
            .iter()
            .nth(index)
            .expect("order holds registry indices")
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
    if profile.is_bypassed(plugin) {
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
