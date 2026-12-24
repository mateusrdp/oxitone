//! The plugin model: the control-side description of a processing stage and
//! the registry that orders plugins into a chain.
//!
//! A plugin has a stable id, a display name and a settings version. Its
//! settings are serde types, held in memory behind [`PluginSettings`] so the
//! host can store, compare, clone and persist them without knowing the type.
//! For each prepared chain the plugin creates a real-time [`Processor`] and a
//! control-side [`PluginControl`] that turns settings into processor state.
//!
//! Native biquad equalizers implement the typed [`BiquadPlugin`] and are
//! registered through [`Biquad`]. A plugin backed by something else (an LV2
//! instance, a C library) implements [`Plugin`] directly; the chain,
//! persistence and host stay unchanged.

use std::any::Any;
use std::collections::BTreeMap;
use std::fmt::Debug;
use std::marker::PhantomData;

use oxitone_dsp::{BankData, Coefficients};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::handover::StateSender;
use crate::layout::ChannelLayout;
use crate::meters::MeterWriter;
use crate::processor::{BankProcessor, Processor};
use crate::store::PipelineKind;

/// Identity of a plugin. `id` is persisted and must never change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PluginInfo {
    pub id: &'static str,
    pub name: &'static str,
    /// Version of the settings schema, raised whenever it changes
    /// incompatibly; older sections are upgraded by the plugin's migration.
    pub settings_version: u32,
    /// Whether a profile with no setting of its own bypasses the plugin.
    pub bypassed_by_default: bool,
}

/// Type-erased plugin settings.
pub trait PluginSettings: Any + Debug + Send + Sync {
    fn to_json(&self) -> Result<Value, serde_json::Error>;
    fn clone_box(&self) -> Box<dyn PluginSettings>;
    fn eq_dyn(&self, other: &dyn PluginSettings) -> bool;
    fn as_any(&self) -> &dyn Any;
    fn as_any_mut(&mut self) -> &mut dyn Any;
}

impl<T> PluginSettings for T
where
    T: Serialize + Clone + PartialEq + Debug + Send + Sync + 'static,
{
    fn to_json(&self) -> Result<Value, serde_json::Error> {
        serde_json::to_value(self)
    }

    fn clone_box(&self) -> Box<dyn PluginSettings> {
        Box::new(self.clone())
    }

    fn eq_dyn(&self, other: &dyn PluginSettings) -> bool {
        other.as_any().downcast_ref::<T>() == Some(self)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

impl Clone for Box<dyn PluginSettings> {
    fn clone(&self) -> Self {
        self.clone_box()
    }
}

impl PartialEq for Box<dyn PluginSettings> {
    fn eq(&self, other: &Self) -> bool {
        self.eq_dyn(other.as_ref())
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SettingsError {
    #[error("invalid settings: {0}")]
    Invalid(#[from] serde_json::Error),
    #[error("settings version {found} is newer than the supported version {supported}")]
    Newer { found: u32, supported: u32 },
    #[error("cannot migrate settings from version {0}")]
    NoMigration(u32),
    #[error("settings do not belong to plugin {0}")]
    WrongType(&'static str),
}

/// The settings each channel uses, or bypass.
#[derive(Debug, Clone, Copy)]
pub enum ChannelSettings<'a> {
    /// The plugin passes audio through unchanged.
    Bypassed,
    /// Channel `c` uses `groups[channel_group[c]]`. Channels in one group
    /// share settings, so plugins compute state once per group.
    Groups {
        groups: &'a [&'a dyn PluginSettings],
        channel_group: &'a [usize],
    },
}

/// The control-side description of a plugin. Implementations are stateless;
/// per-chain state lives in the [`PluginControl`] they create.
pub trait Plugin: Send + Sync {
    fn info(&self) -> PluginInfo;

    fn default_settings(&self) -> Box<dyn PluginSettings>;

    /// Decodes a settings section written with schema `version`, migrating
    /// older versions to the current one.
    fn decode_settings(
        &self,
        version: u32,
        value: Value,
    ) -> Result<Box<dyn PluginSettings>, SettingsError>;

    /// Whether `settings` has this plugin's settings type.
    fn accepts(&self, settings: &dyn PluginSettings) -> bool;

    /// Creates the real-time processor for a chain at `sample_rate` over
    /// `layout`, starting from `initial`, and the control that updates it.
    /// A processor with something to show keeps `meters` and publishes to
    /// it once per quantum.
    fn instantiate(
        &self,
        sample_rate: f64,
        layout: &ChannelLayout,
        initial: ChannelSettings<'_>,
        meters: MeterWriter,
    ) -> (Box<dyn Processor>, Box<dyn PluginControl>);

    /// The plugin's analytic frequency response at `sample_rate`, for
    /// drawing curves; `None` if it has none (for example a dynamics
    /// processor).
    fn response(&self, sample_rate: f64) -> Option<Box<dyn ResponseModel>> {
        let _ = sample_rate;
        None
    }
}

/// Analytic frequency response of a plugin at one sample rate. Built once
/// per rate, so expensive set-up stays out of the per-edit path.
pub trait ResponseModel {
    /// Biquad stages whose cascade has the plugin's response for `settings`
    /// (including any preamp).
    fn stages(&self, settings: &dyn PluginSettings) -> Vec<Coefficients>;
}

/// Control side of one plugin instance in a running chain.
pub trait PluginControl: Send {
    /// Computes new processor state and hands it to the audio thread, where
    /// it replaces the current state with a click-free transition.
    fn apply(&mut self, settings: ChannelSettings<'_>);

    /// Frames of delay the processor reports once it has taken the settings
    /// last given to `apply` (or the initial ones). The control side reads
    /// this to tell the graph about a change in latency without waiting for
    /// the audio thread.
    fn latency(&self) -> usize {
        0
    }

    /// The linear gain a volume control applies ahead of the chain, for
    /// processors that judge the level of the material.
    fn set_source_volume(&mut self, _linear: f32) {}
}

/// A plugin implemented as a biquad cascade per channel.
pub trait BiquadPlugin: Send + Sync + 'static {
    type Settings: Serialize
        + DeserializeOwned
        + Clone
        + PartialEq
        + Default
        + Debug
        + Send
        + Sync
        + 'static;
    /// Control-side data that depends only on the sample rate, built once
    /// per chain (for example the graphic EQ's interaction matrix).
    type Designer: Send + 'static;

    const INFO: PluginInfo;

    fn designer(sample_rate: f64) -> Self::Designer;

    /// Settings from a file, held to their ranges.
    fn clamped(settings: Self::Settings) -> Self::Settings;

    /// Active stages for one channel group.
    fn stages(designer: &Self::Designer, settings: &Self::Settings) -> Vec<Coefficients>;

    /// Upgrades a section written with settings version `from` (older than
    /// the current one) to the current schema.
    fn migrate(from: u32, value: Value) -> Result<Value, SettingsError> {
        let _ = value;
        Err(SettingsError::NoMigration(from))
    }
}

/// Settings of a plugin that has had only one settings version.
pub(crate) fn decode<S: DeserializeOwned>(
    info: &PluginInfo,
    version: u32,
    value: Value,
) -> Result<S, SettingsError> {
    if version > info.settings_version {
        return Err(SettingsError::Newer {
            found: version,
            supported: info.settings_version,
        });
    }
    Ok(serde_json::from_value(value)?)
}

/// Registers a [`BiquadPlugin`] as a [`Plugin`].
pub struct Biquad<P>(PhantomData<fn() -> P>);

impl<P> Biquad<P> {
    pub fn new() -> Self {
        Biquad(PhantomData)
    }
}

impl<P> Default for Biquad<P> {
    fn default() -> Self {
        Self::new()
    }
}

impl<P: BiquadPlugin> Plugin for Biquad<P> {
    fn info(&self) -> PluginInfo {
        P::INFO
    }

    fn default_settings(&self) -> Box<dyn PluginSettings> {
        Box::new(P::Settings::default())
    }

    fn decode_settings(
        &self,
        version: u32,
        value: Value,
    ) -> Result<Box<dyn PluginSettings>, SettingsError> {
        let supported = P::INFO.settings_version;
        let value = match version {
            v if v == supported => value,
            v if v > supported => {
                return Err(SettingsError::Newer {
                    found: v,
                    supported,
                });
            }
            v => P::migrate(v, value)?,
        };
        Ok(Box::new(P::clamped(serde_json::from_value(value)?)))
    }

    fn accepts(&self, settings: &dyn PluginSettings) -> bool {
        settings.as_any().is::<P::Settings>()
    }

    fn instantiate(
        &self,
        sample_rate: f64,
        layout: &ChannelLayout,
        initial: ChannelSettings<'_>,
        _meters: MeterWriter,
    ) -> (Box<dyn Processor>, Box<dyn PluginControl>) {
        let designer = P::designer(sample_rate);
        let channels = layout.channels();
        let state = bank_data::<P>(&designer, channels, initial);
        let (processor, sender) = BankProcessor::new(Box::new(state), sample_rate);
        let control = BiquadControl::<P> {
            designer,
            channels,
            sender,
        };
        (Box::new(processor), Box::new(control))
    }

    fn response(&self, sample_rate: f64) -> Option<Box<dyn ResponseModel>> {
        Some(Box::new(BiquadResponse::<P> {
            designer: P::designer(sample_rate),
        }))
    }
}

struct BiquadResponse<P: BiquadPlugin> {
    designer: P::Designer,
}

impl<P: BiquadPlugin> ResponseModel for BiquadResponse<P> {
    fn stages(&self, settings: &dyn PluginSettings) -> Vec<Coefficients> {
        match settings.as_any().downcast_ref::<P::Settings>() {
            Some(s) => P::stages(&self.designer, s),
            None => Vec::new(),
        }
    }
}

struct BiquadControl<P: BiquadPlugin> {
    designer: P::Designer,
    channels: usize,
    sender: StateSender<BankData>,
}

impl<P: BiquadPlugin> PluginControl for BiquadControl<P> {
    fn apply(&mut self, settings: ChannelSettings<'_>) {
        let state = bank_data::<P>(&self.designer, self.channels, settings);
        self.sender.send(Box::new(state));
    }
}

/// Packs per-channel stages; a bypassed plugin becomes an empty bank, which
/// the audio thread crossfades to and then skips entirely.
fn bank_data<P: BiquadPlugin>(
    designer: &P::Designer,
    channels: usize,
    settings: ChannelSettings<'_>,
) -> BankData {
    let ChannelSettings::Groups {
        groups,
        channel_group,
    } = settings
    else {
        return BankData::passthrough(channels);
    };
    debug_assert_eq!(channel_group.len(), channels);
    let group_stages: Vec<Vec<Coefficients>> = groups
        .iter()
        .map(|g| match g.as_any().downcast_ref::<P::Settings>() {
            Some(s) => P::stages(designer, s),
            None => {
                // Profiles only store settings the plugin accepts.
                debug_assert!(false, "foreign settings passed to {}", P::INFO.id);
                Vec::new()
            }
        })
        .collect();
    let per_channel: Vec<&[Coefficients]> = channel_group
        .iter()
        .map(|&g| group_stages[g].as_slice())
        .collect();
    BankData::new(&per_channel)
}

/// Every available plugin, and which of them each pipeline runs, in what
/// default order (a profile can rearrange them).
///
/// Plugins are addressed by their catalogue index, their position in
/// registration order, which is the same in both pipelines. A pipeline
/// uses the plugins [`Registry::place`] gave it.
#[derive(Default)]
pub struct Registry {
    plugins: Vec<Box<dyn Plugin>>,
    /// Catalogue indices per pipeline, in default chain order.
    defaults: [Vec<usize>; 2],
    /// Per pipeline, the plugin that comes after all others unless a profile
    /// says otherwise.
    last: [Option<usize>; 2],
    /// Settings a pipeline starts a plugin from, where they differ from the
    /// plugin's own defaults.
    pipeline_settings: [BTreeMap<&'static str, Box<dyn PluginSettings>>; 2],
}

impl Registry {
    pub fn new() -> Self {
        Registry::default()
    }

    /// The registry with every built-in plugin.
    pub fn builtin() -> Self {
        let mut registry = Registry::new();
        crate::plugins::register_builtin(&mut registry);
        registry
    }

    /// Adds a plugin to the catalogue. It runs in no pipeline until it is
    /// placed.
    ///
    /// # Panics
    /// If a plugin with the same id is already registered.
    pub fn register(&mut self, plugin: impl Plugin + 'static) {
        let id = plugin.info().id;
        assert!(self.get(id).is_none(), "plugin id {id} registered twice");
        self.plugins.push(Box::new(plugin));
    }

    /// Appends a registered plugin to the end of pipeline `kind`'s default
    /// chain order.
    ///
    /// # Panics
    /// If the plugin is not registered or is already in that pipeline.
    pub fn place(&mut self, kind: PipelineKind, id: &str) {
        let index = self
            .index_of(id)
            .unwrap_or_else(|| panic!("plugin {id} is not registered"));
        let order = &mut self.defaults[kind.index()];
        assert!(!order.contains(&index), "plugin {id} placed twice");
        order.push(index);
    }

    /// Puts a registered plugin at the start of pipeline `kind`'s default
    /// chain order.
    ///
    /// # Panics
    /// If the plugin is not registered or is already in that pipeline.
    pub fn place_first(&mut self, kind: PipelineKind, id: &str) {
        self.place(kind, id);
        self.defaults[kind.index()].rotate_right(1);
    }

    /// Appends a registered plugin to pipeline `kind`'s default chain order,
    /// and to the order of every profile that does not name it, whatever was
    /// moved there.
    ///
    /// # Panics
    /// If the plugin is not registered or is already in that pipeline.
    pub fn place_last(&mut self, kind: PipelineKind, id: &str) {
        self.place(kind, id);
        self.last[kind.index()] = self.index_of(id);
    }

    /// Makes `settings` the defaults of plugin `id` in pipeline `kind`.
    ///
    /// # Panics
    /// If the plugin is not registered or the settings are not its own.
    pub fn set_default_settings(
        &mut self,
        kind: PipelineKind,
        id: &str,
        settings: impl PluginSettings,
    ) {
        let plugin = self
            .get(id)
            .unwrap_or_else(|| panic!("plugin {id} is not registered"));
        assert!(plugin.accepts(&settings), "foreign settings for {id}");
        let id = plugin.info().id;
        self.pipeline_settings[kind.index()].insert(id, Box::new(settings));
    }

    /// The settings `plugin` has in pipeline `kind` where a profile holds
    /// none.
    pub fn default_settings(
        &self,
        kind: PipelineKind,
        plugin: &dyn Plugin,
    ) -> Box<dyn PluginSettings> {
        self.pipeline_settings[kind.index()]
            .get(plugin.info().id)
            .map_or_else(|| plugin.default_settings(), |s| s.clone_box())
    }

    pub fn get(&self, id: &str) -> Option<&dyn Plugin> {
        self.iter().find(|p| p.info().id == id)
    }

    /// The plugin at a catalogue index, which orders and controllers hold.
    pub(crate) fn at(&self, index: usize) -> &dyn Plugin {
        self.iter()
            .nth(index)
            .expect("orders hold registry indices")
    }

    /// Position of a plugin in registration order.
    pub fn index_of(&self, id: &str) -> Option<usize> {
        self.iter().position(|p| p.info().id == id)
    }

    /// Number of registered plugins, whichever pipeline runs them.
    pub fn len(&self) -> usize {
        self.plugins.len()
    }

    pub fn is_empty(&self) -> bool {
        self.plugins.is_empty()
    }

    /// Plugins in registration order.
    pub fn iter(&self) -> impl Iterator<Item = &dyn Plugin> {
        self.plugins.iter().map(|p| p.as_ref())
    }

    /// Catalogue indices of the plugins pipeline `kind` runs, in their
    /// default order.
    pub fn default_order(&self, kind: PipelineKind) -> &[usize] {
        &self.defaults[kind.index()]
    }

    /// Catalogue index of the plugin given to [`Registry::place_last`].
    pub(crate) fn last(&self, kind: PipelineKind) -> Option<usize> {
        self.last[kind.index()]
    }

    /// Whether pipeline `kind` runs the plugin with catalogue index `index`.
    pub fn runs_in(&self, kind: PipelineKind, index: usize) -> bool {
        self.default_order(kind).contains(&index)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::{
        AutoGain, Compressor, GraphicEq, Limiter, NoiseGate, NoiseReduction, ParametricEq,
    };
    use oxitone_dsp::{GraphicSettings, ParametricSettings};

    #[test]
    fn builtin_chain_order_and_ids() {
        let registry = Registry::builtin();
        let ids: Vec<_> = registry.iter().map(|p| p.info().id).collect();
        assert_eq!(ids[..2], [GraphicEq::INFO.id, ParametricEq::INFO.id]);
        assert_eq!(&registry.default_order(PipelineKind::Output)[..2], [0, 1]);
        // The input starts with noise reduction and the gate, in front of
        // the equalizers.
        let reduction = registry.index_of(NoiseReduction::INFO.id).unwrap();
        let gate = registry.index_of(NoiseGate::INFO.id).unwrap();
        // The dynamics that follow the equalizers come last.
        let [auto_gain, compressor, limiter] =
            [AutoGain::INFO.id, Compressor::INFO.id, Limiter::INFO.id]
                .map(|id| registry.index_of(id).unwrap());
        assert_eq!(
            registry.default_order(PipelineKind::Input),
            [reduction, gate, 0, 1, auto_gain, compressor, limiter]
        );
    }

    #[test]
    fn pipelines_have_their_own_sets_and_orders() {
        let mut registry = Registry::new();
        registry.register(Biquad::<GraphicEq>::new());
        registry.register(Biquad::<ParametricEq>::new());
        registry.place(PipelineKind::Output, "graphic_eq");
        registry.place(PipelineKind::Input, "parametric_eq");
        registry.place(PipelineKind::Input, "graphic_eq");
        assert_eq!(registry.default_order(PipelineKind::Output), [0]);
        assert_eq!(registry.default_order(PipelineKind::Input), [1, 0]);
        assert!(!registry.runs_in(PipelineKind::Output, 1));
        assert!(registry.runs_in(PipelineKind::Input, 1));
    }

    #[test]
    fn settings_round_trip_through_json() {
        let registry = Registry::builtin();
        let plugin = registry.get("graphic_eq").unwrap();
        let mut settings = GraphicSettings::default();
        settings.gains_db[3] = 4.5;
        let json = settings.to_json().unwrap();
        let decoded = plugin.decode_settings(1, json).unwrap();
        assert!(decoded.eq_dyn(&settings));
        assert!(plugin.accepts(decoded.as_ref()));
        assert!(!plugin.accepts(&ParametricSettings::default()));
    }

    #[test]
    fn newer_settings_versions_are_rejected() {
        let registry = Registry::builtin();
        let plugin = registry.get("parametric_eq").unwrap();
        let err = plugin
            .decode_settings(2, serde_json::json!({}))
            .unwrap_err();
        assert!(matches!(err, SettingsError::Newer { found: 2, .. }));
    }

    #[test]
    fn response_matches_the_processed_stages() {
        let registry = Registry::builtin();
        let plugin = registry.get("graphic_eq").unwrap();
        let mut settings = GraphicSettings::default();
        settings.gains_db[18] = 6.0;
        let model = plugin.response(48_000.0).unwrap();
        let stages = model.stages(&settings);
        let db = oxitone_dsp::response::cascade_db(&stages, 1000.0, 48_000.0);
        assert!((db - 6.0).abs() < 0.05);
        assert!(model.stages(&ParametricSettings::default()).is_empty());
    }

    #[test]
    #[should_panic(expected = "registered twice")]
    fn duplicate_ids_are_refused() {
        let mut registry = Registry::builtin();
        registry.register(Biquad::<GraphicEq>::new());
    }
}
