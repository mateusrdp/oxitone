//! The two pipelines, which share one implementation:
//!
//! - output: apps → "OxiTone Output" (virtual sink) → chain → device;
//! - input: device → chain → "OxiTone Input" (virtual source) → apps.
//!
//! A [`Spec`] holds what differs between them: node names, the virtual
//! node's media class, which devices qualify, the default-device keys and
//! which ports are linked. [`Pipeline::reconcile`] compares the desired
//! graph (derived from the current registry snapshot and default-device
//! metadata) with the objects OxiTone owns and creates or destroys only what
//! differs. It is idempotent and runs after every coalesced batch of
//! registry changes, so ports appearing one by one, devices being unplugged
//! and layout changes all go through the same path.

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;

use oxitone_core::{
    Chain, ChainController, ChannelLayout, ChosenDevice, DeviceSelection, Follow, PipelineKind,
    Profile, StateSender,
};
use pipewire::core::CoreRc;
use pipewire::link::Link;
use pipewire::metadata::Metadata;
use pipewire::node::Node;
use pipewire::properties::properties;
use pipewire::proxy::{ProxyListener, ProxyT};
use pipewire::spa::param::ParamType;
use pipewire::spa::pod::Pod;

use crate::engine::{Device, Event, Scheduler};
use crate::filter::{DspFilter, FilterConfig, FilterState};
use crate::graph::{CardDevice, Graph, NodeInfo, OWN_NODE_PREFIX, PortDirection, match_ports};
use crate::rate::RateSignal;
use crate::volume::{MIN_GAIN, props_pod};

/// Rate assumed until the process callback has reported the real one.
const INITIAL_RATE: u32 = 48_000;
/// Largest quantum PipeWire allows by default; only informs `prepare`.
const MAX_FRAMES: usize = 8192;
/// Past system default choices kept for following the active device.
const HISTORY_LEN: usize = 16;

/// What differs between the output and the input pipeline.
#[derive(Debug)]
pub struct Spec {
    pub kind: PipelineKind,
    /// The virtual device apps play to or record from.
    pub node_name: &'static str,
    pub node_description: &'static str,
    media_class: &'static str,
    pub filter_name: &'static str,
    filter_description: &'static str,
    /// Metadata key of the effective default device.
    default_key: &'static str,
    /// Metadata key of the configured default device, which OxiTone takes
    /// while the pipeline is on.
    configured_default_key: &'static str,
    /// Whether the chain cancels the device's own volume. The virtual
    /// node's volume then is the only one that counts, so a given volume
    /// sounds as it does with no pipeline.
    cancels_device_volume: bool,
}

pub const OUTPUT: Spec = Spec {
    kind: PipelineKind::Output,
    node_name: "oxitone_output",
    node_description: "OxiTone Output",
    media_class: "Audio/Sink",
    filter_name: "oxitone_output_chain",
    filter_description: "OxiTone Output Chain",
    default_key: "default.audio.sink",
    configured_default_key: "default.configured.audio.sink",
    cancels_device_volume: true,
};

pub const INPUT: Spec = Spec {
    kind: PipelineKind::Input,
    node_name: "oxitone_input",
    node_description: "OxiTone Input",
    media_class: "Audio/Source/Virtual",
    filter_name: "oxitone_input_chain",
    filter_description: "OxiTone Input Chain",
    default_key: "default.audio.source",
    configured_default_key: "default.configured.audio.source",
    cancels_device_volume: false,
};

impl Spec {
    pub fn of(kind: PipelineKind) -> &'static Spec {
        match kind {
            PipelineKind::Output => &OUTPUT,
            PipelineKind::Input => &INPUT,
        }
    }
}

/// One kind of default device from the `default` metadata.
#[derive(Debug, Default)]
pub struct DefaultDevice {
    /// The effective default (`default.audio.*`).
    pub effective: Option<String>,
    /// The user-configured default (`default.configured.audio.*`).
    pub configured: Option<String>,
}

impl DefaultDevice {
    /// The session manager's own choice of device: the effective default,
    /// unless the configured default is OxiTone's node. Then the effective
    /// default is OxiTone's node, or, while that is being re-created for a
    /// new channel layout, only a stand-in. Following the stand-in moved
    /// the target to another device with another layout, whose re-creation
    /// revealed the first device as the stand-in, endlessly.
    fn session_choice(&self) -> Option<&str> {
        match self.configured.as_deref() {
            Some(name) if name.starts_with(OWN_NODE_PREFIX) => None,
            _ => self.effective.as_deref(),
        }
    }
}

/// Default sink and source from the `default` metadata.
#[derive(Debug, Default)]
pub struct Defaults {
    pub sink: DefaultDevice,
    pub source: DefaultDevice,
}

impl Defaults {
    pub fn get(&self, kind: PipelineKind) -> &DefaultDevice {
        match kind {
            PipelineKind::Output => &self.sink,
            PipelineKind::Input => &self.source,
        }
    }

    /// Records a metadata property. Returns whether the key is one of the
    /// default-device keys; a `None` key clears every property.
    pub fn update(&mut self, key: Option<&str>, value: Option<&str>) -> bool {
        let Some(key) = key else {
            *self = Defaults::default();
            return true;
        };
        for (spec, device) in [(&OUTPUT, &mut self.sink), (&INPUT, &mut self.source)] {
            if key == spec.default_key {
                device.effective = parse_default_name(value);
                return true;
            }
            if key == spec.configured_default_key {
                device.configured = parse_default_name(value);
                return true;
            }
        }
        false
    }
}

/// A device the user made the system default, and its card once seen. A
/// card profile change (7.1 to stereo, A2DP to HFP) replaces the card's
/// nodes with differently named ones; the card name carries the choice over.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Choice {
    name: String,
    card: Option<String>,
}

impl Choice {
    fn new(name: &str) -> Self {
        Choice {
            name: name.to_owned(),
            card: None,
        }
    }
}

/// Where a remembered device leads now.
#[derive(Debug, PartialEq, Eq)]
enum Resolution<'g> {
    Device(&'g NodeInfo),
    /// Its card is switching profiles and will bring a device back.
    Pending,
    /// Missing or unplugged.
    Skip,
}

/// Resolves a device by name, or through its card once the node is gone.
/// An unplugged device is skipped, not replaced by another of its card.
fn resolve<'g>(
    graph: &'g Graph,
    kind: PipelineKind,
    name: &str,
    card: Option<&str>,
) -> Resolution<'g> {
    if let Some(node) = graph.node_by_name(name).filter(|n| n.is_device_for(kind)) {
        return match graph.is_available(node) {
            true => Resolution::Device(node),
            false => Resolution::Skip,
        };
    }
    match card.map(|c| graph.card_device(c, kind)) {
        Some(CardDevice::Device(node)) if graph.is_available(node) => Resolution::Device(node),
        Some(CardDevice::Pending) => Resolution::Pending,
        _ => Resolution::Skip,
    }
}

/// Resolves the device chosen in the app: its node while it exists (plugged
/// in or not, since the user picked it), else its card's current device.
fn chosen_device<'g>(
    graph: &'g Graph,
    kind: PipelineKind,
    chosen: &ChosenDevice,
) -> Resolution<'g> {
    if let Some(node) = graph
        .node_by_name(&chosen.name)
        .filter(|n| n.is_device_for(kind))
    {
        return Resolution::Device(node);
    }
    match chosen.card.as_deref().map(|c| graph.card_device(c, kind)) {
        Some(CardDevice::Device(node)) => Resolution::Device(node),
        Some(CardDevice::Pending) => Resolution::Pending,
        _ => Resolution::Skip,
    }
}

/// The device the session manager would make the default without OxiTone's
/// node, by WirePlumber's rules: while the configured default is a real
/// device, the effective default is its own choice; otherwise the most recent choice in
/// `history` that is plugged in, then the current target (each followed to
/// its card's new device after a profile change), then the
/// highest-priority device. Unplugged routes are skipped throughout.
/// `None` while the device to use is still being created by a profile
/// change, so that audio does not detour through another device meanwhile.
fn active_device<'g>(
    graph: &'g Graph,
    kind: PipelineKind,
    defaults: &DefaultDevice,
    history: &[Choice],
    target: Option<(&str, Option<&str>)>,
) -> Option<&'g NodeInfo> {
    if let Some(Resolution::Device(node)) = defaults
        .session_choice()
        .map(|name| resolve(graph, kind, name, None))
    {
        return Some(node);
    }
    let remembered = history
        .iter()
        .map(|c| (c.name.as_str(), c.card.as_deref()))
        .chain(target);
    for (name, card) in remembered {
        match resolve(graph, kind, name, card) {
            Resolution::Device(node) => return Some(node),
            Resolution::Pending => return None,
            Resolution::Skip => {}
        }
    }
    graph
        .devices(kind)
        .filter(|n| graph.is_available(n))
        .max_by_key(|n| n.priority)
        // With every route unplugged, any device beats none.
        .or_else(|| graph.devices(kind).max_by_key(|n| n.priority))
}

/// Moves `name` to the front of a choice history, as WirePlumber's
/// default-node stack does. OxiTone's own nodes are not choices.
fn remember(history: &mut Vec<Choice>, name: &str) {
    if name.starts_with(OWN_NODE_PREFIX) {
        return;
    }
    let choice = match history.iter().position(|c| c.name == name) {
        Some(at) => history.remove(at),
        None => Choice::new(name),
    };
    history.insert(0, choice);
    history.truncate(HISTORY_LEN);
}

/// Keeps the choices in step with the graph: learns each present device's
/// card, and renames a choice whose node is gone to its card's current
/// device, so that the hand-back names a device that exists.
fn update_choices(history: &mut Vec<Choice>, graph: &Graph, kind: PipelineKind) {
    for choice in history.iter_mut() {
        match graph
            .node_by_name(&choice.name)
            .filter(|n| n.is_device_for(kind))
        {
            Some(node) => {
                if let Some(card) = graph.card_name(node) {
                    if choice.card.as_deref() != Some(card) {
                        choice.card = Some(card.to_owned());
                    }
                }
            }
            None => {
                if let Some(CardDevice::Device(node)) =
                    choice.card.as_deref().map(|c| graph.card_device(c, kind))
                {
                    choice.name.clone_from(&node.name);
                }
            }
        }
    }
    let mut seen = Vec::with_capacity(history.len());
    history.retain(|c| {
        let first = !seen.contains(&c.name);
        seen.push(c.name.clone());
        first
    });
}

/// Follows the system default: the session manager's choice while the
/// configured default is a real device. While OxiTone's own node is the
/// default (the normal state), keeps the current target, falling back to
/// the highest-priority device if that disappears.
fn default_device<'g>(
    graph: &'g Graph,
    kind: PipelineKind,
    defaults: &DefaultDevice,
    target: Option<&str>,
) -> Option<&'g NodeInfo> {
    let device = |name: &str| graph.node_by_name(name).filter(|n| n.is_device_for(kind));
    defaults
        .session_choice()
        .and_then(device)
        .or_else(|| target.and_then(device))
        .or_else(|| graph.devices(kind).max_by_key(|n| n.priority))
}

/// Parses the `{"name": "..."}` JSON used by default-device metadata.
pub fn parse_default_name(value: Option<&str>) -> Option<String> {
    let json: serde_json::Value = serde_json::from_str(value?).ok()?;
    json.get("name")?.as_str().map(str::to_owned)
}

/// A proxy for an object OxiTone created, with its server-side id once
/// bound and a flag set if the server removed it or creation failed.
///
/// Dropping it destroys the server-side object: `pw_proxy_destroy` sends
/// `core.destroy` itself. Destroying it any other way as well (registry or
/// `Core::destroy_object`) destroys it twice, which PipeWire 1.0.5 answers
/// with "unknown resource" errors and, racing with link teardown,
/// intermittent heap corruption in the daemon.
struct Owned<P> {
    // Also kept alive for the listener, which is attached to it.
    proxy: P,
    global_id: Rc<Cell<Option<u32>>>,
    dead: Rc<Cell<bool>>,
    _listener: ProxyListener,
}

impl<P: ProxyT> Owned<P> {
    fn new(proxy: P, scheduler: &Rc<Scheduler>) -> Self {
        let global_id = Rc::new(Cell::new(None));
        let dead = Rc::new(Cell::new(false));
        let listener = {
            let (id, dead_bound, dead_error) = (global_id.clone(), dead.clone(), dead.clone());
            let (s1, s2, s3) = (scheduler.clone(), scheduler.clone(), scheduler.clone());
            proxy
                .upcast_ref()
                .add_listener_local()
                .bound(move |gid| {
                    id.set(Some(gid));
                    s1.request();
                })
                .removed(move || {
                    dead_bound.set(true);
                    s2.request();
                })
                .error(move |_, res, message| {
                    log::warn!("object creation failed ({res}): {message}");
                    dead_error.set(true);
                    s3.request();
                })
                .register()
        };
        Owned {
            proxy,
            global_id,
            dead,
            _listener: listener,
        }
    }
}

/// The virtual sink or source apps use.
struct VirtualNode {
    node: Owned<Node>,
    layout: ChannelLayout,
}

struct ChainSlot {
    filter: DspFilter,
    chain_sender: StateSender<Chain>,
    chain_rate: u32,
    /// Latency in frames the filter announces; a new filter starts at 0.
    latency: u32,
}

pub struct Pipeline {
    spec: &'static Spec,
    core: CoreRc,
    scheduler: Rc<Scheduler>,
    rate_changed: RateSignal,
    events: Rc<dyn Fn(Event)>,
    /// Builds chains and keeps the current one in sync with the profile.
    controller: ChainController,
    /// Name of the device the chain plays to or records from.
    target: Option<String>,
    /// What the app selected: a device, or what to follow.
    selection: DeviceSelection,
    /// Devices the user made the system default, most recent first. While
    /// OxiTone's node holds the default, the session manager's own choice is
    /// hidden; this history reproduces it.
    history: Vec<Choice>,
    /// Card of the target, to follow it through a profile change.
    target_card: Option<String>,
    /// Volume of a virtual node retired for a new layout, for its
    /// replacement.
    carried_volume: Option<f32>,
    /// The configured default as last seen, to notice the user's choices.
    seen_configured: Option<String>,
    /// Whether the pipeline is on. While off, OxiTone's nodes are removed
    /// and the system default goes back to the target device.
    enabled: bool,
    /// Device list last reported to the application.
    devices: Vec<Device>,
    /// Target and layout last reported to the application.
    reported_target: Option<(String, ChannelLayout)>,
    virtual_node: Option<VirtualNode>,
    chain: Option<ChainSlot>,
    /// Node id of a filter that was destroyed but whose removal the
    /// registry has not confirmed yet.
    removed_filter: Option<u32>,
    links: HashMap<(u32, u32), Owned<Link>>,
}

impl Pipeline {
    pub fn new(
        spec: &'static Spec,
        core: CoreRc,
        scheduler: Rc<Scheduler>,
        rate_changed: RateSignal,
        events: Rc<dyn Fn(Event)>,
        controller: ChainController,
        selection: DeviceSelection,
        enabled: bool,
    ) -> Self {
        Pipeline {
            spec,
            core,
            scheduler,
            rate_changed,
            events,
            controller,
            target: None,
            selection,
            history: Vec::new(),
            target_card: None,
            carried_volume: None,
            seen_configured: None,
            enabled,
            devices: Vec::new(),
            reported_target: None,
            virtual_node: None,
            chain: None,
            removed_filter: None,
            links: HashMap::new(),
        }
    }

    /// Applies a profile to the running chain (and to chains built later).
    /// New coefficients reach the audio thread lock-free and crossfade in;
    /// a new plugin order arrives as a new chain that crossfades in.
    pub fn set_profile(&mut self, profile: Profile) {
        let reordered = self.controller.set_profile(profile);
        if let (Some(chain), Some(slot)) = (reordered, self.chain.as_mut()) {
            slot.chain_sender.send(chain);
        }
        self.sync_latency();
    }

    /// Tells the graph the chain's latency if it differs from what the
    /// filter announces. Called wherever the chain or its settings change,
    /// on this thread, so nothing watches the audio thread for it.
    fn sync_latency(&mut self) {
        let frames = u32::try_from(self.controller.latency()).unwrap_or(u32::MAX);
        let Some(slot) = self.chain.as_mut() else {
            return;
        };
        if slot.latency == frames {
            return;
        }
        match slot.filter.set_latency(frames) {
            Ok(()) => {
                log::info!("{:?} latency {frames} frames", self.spec.kind);
                slot.latency = frames;
            }
            Err(e) => log::error!("cannot update the latency: {e}"),
        }
    }

    /// Changes the device selection. Takes effect at the next
    /// reconciliation.
    pub fn set_device(&mut self, selection: DeviceSelection) {
        self.selection = selection;
    }

    /// Turns the pipeline on or off. Takes effect at the next
    /// reconciliation.
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    pub fn reconcile(&mut self, graph: &Graph, defaults: &Defaults, metadata: Option<&Metadata>) {
        let kind = self.spec.kind;
        let defaults = defaults.get(kind);
        self.links.retain(|_, l| !l.dead.get());
        if self
            .virtual_node
            .as_ref()
            .is_some_and(|v| v.node.dead.get())
        {
            self.virtual_node = None;
        }

        if self
            .removed_filter
            .is_some_and(|id| graph.node(id).is_none())
        {
            self.removed_filter = None;
        }
        self.report_devices(graph);
        self.record_choice(defaults);
        update_choices(&mut self.history, graph, kind);
        let target = self
            .select_target(graph, defaults)
            .map(|node| (node, graph.device_layout(node.id, kind)));
        if let Some((node, layout)) = &target {
            self.report_target(node, layout);
        }
        if !self.enabled {
            self.retire_all(graph, defaults, metadata);
            return;
        }
        let Some((target, layout)) = target else {
            self.drop_links();
            return;
        };
        if layout.is_empty() {
            // Ports not announced yet; the next registry batch retriggers.
            return;
        }

        if !self.retire_mismatched(graph, &layout) {
            return;
        }
        self.create_virtual_node(&layout);
        self.create_chain(&layout);

        let (Some(node_id), Some(filter_id)) = (
            self.virtual_node
                .as_ref()
                .and_then(|v| v.node.global_id.get()),
            self.chain.as_ref().and_then(|c| c.filter.node_id()),
        ) else {
            return;
        };
        let desired = self.desired_links(graph, node_id, filter_id, target.id, layout.channels());
        // Take the default, which makes WirePlumber move streams to the
        // virtual node, only once the whole path to the device is linked;
        // otherwise turning the pipeline on routes streams into a node with
        // no path for a moment.
        let path_ready = !desired.is_empty()
            && desired
                .iter()
                .all(|&(output, input)| graph.link_between(output, input).is_some());
        self.apply_links(desired);

        let device_gain = graph.volume(target.id);
        // A sink's volume scales its monitor ports, which feed the chain. A
        // source's volume is applied after it.
        if self.spec.cancels_device_volume
            && let Some(volume) = graph.volume(node_id)
        {
            self.controller.set_source_volume(volume);
        }
        if self.spec.cancels_device_volume {
            let gain = device_gain.unwrap_or(1.0).max(MIN_GAIN);
            self.controller.set_output_gain(gain.recip());
        }
        // Without the device's volume the cancelling would be off by that
        // volume once it arrives, which is audible as a jump.
        let volume_known = !self.spec.cancels_device_volume || device_gain.is_some();
        if let Some(metadata) = metadata {
            if path_ready
                && volume_known
                && defaults.configured.as_deref() != Some(self.spec.node_name)
            {
                if let Some(gain) = device_gain.filter(|_| self.spec.cancels_device_volume) {
                    // The volume carries over, so the level does not jump
                    // when the pipeline takes over.
                    self.set_virtual_volume(gain, layout.channels());
                }
                self.set_default(metadata, self.spec.node_name);
            }
        }
    }

    /// Sends the selectable devices to the application when they change.
    fn report_devices(&mut self, graph: &Graph) {
        let mut devices: Vec<Device> = graph
            .devices(self.spec.kind)
            .map(|n| Device {
                name: n.name.clone(),
                description: n.description.clone(),
                card: graph.card_name(n).map(str::to_owned),
            })
            .collect();
        devices.sort_by(|a, b| a.description.cmp(&b.description));
        if devices != self.devices {
            (self.events)(Event::Devices {
                kind: self.spec.kind,
                devices: devices.clone(),
            });
            self.devices = devices;
        }
    }

    /// Records a new configured default that names a real device, which is
    /// the user's choice in system settings (or, at startup, the choice the
    /// session manager restored). The device need not exist: a choice made
    /// while it is unplugged applies once it is back.
    fn record_choice(&mut self, defaults: &DefaultDevice) {
        if self.seen_configured == defaults.configured {
            return;
        }
        self.seen_configured.clone_from(&defaults.configured);
        if let Some(name) = defaults.configured.as_deref() {
            remember(&mut self.history, name);
        }
    }

    /// Uses the device chosen in the app while it exists; otherwise follows
    /// the active device or the system default, as selected. Only nodes
    /// passing [`NodeInfo::is_device_for`] are ever chosen.
    fn select_target<'g>(
        &mut self,
        graph: &'g Graph,
        defaults: &DefaultDevice,
    ) -> Option<&'g NodeInfo> {
        let kind = self.spec.kind;
        let target = self.target.as_deref();
        let remembered = target.map(|t| (t, self.target_card.as_deref()));
        let node = match &self.selection {
            DeviceSelection::Device(chosen) => match chosen_device(graph, kind, chosen) {
                Resolution::Device(node) => {
                    self.update_chosen(graph, node);
                    Some(node)
                }
                Resolution::Pending => None,
                Resolution::Skip => active_device(graph, kind, defaults, &self.history, remembered),
            },
            DeviceSelection::Follow(Follow::Active) => {
                active_device(graph, kind, defaults, &self.history, remembered)
            }
            DeviceSelection::Follow(Follow::Default) => {
                default_device(graph, kind, defaults, target)
            }
        }?;
        self.set_target(node, graph.card_name(node));
        Some(node)
    }

    /// Keeps the device chosen in the app in step with the node it resolved
    /// to: learns its card and description, and after a card profile change
    /// moves the choice to the card's new node. The application stores the
    /// result, so the selector shows the device and a restart finds it.
    fn update_chosen(&mut self, graph: &Graph, node: &NodeInfo) {
        let DeviceSelection::Device(chosen) = &mut self.selection else {
            return;
        };
        let updated = ChosenDevice {
            name: node.name.clone(),
            card: graph.card_name(node).map(str::to_owned),
            description: Some(node.description.clone()).filter(|d| !d.is_empty()),
        };
        if *chosen != updated {
            if chosen.name != updated.name {
                log::info!(
                    "{:?} chosen device moved to {} after a profile change",
                    self.spec.kind,
                    updated.name
                );
            }
            let previous = std::mem::replace(chosen, updated.clone()).name;
            (self.events)(Event::Chosen {
                kind: self.spec.kind,
                previous,
                device: updated,
            });
        }
    }

    /// The device the configured default goes back to when OxiTone lets go
    /// of it. Following the active device, that is the user's latest choice
    /// even if it is unplugged, so the session manager keeps resolving it
    /// as it would have; handing over the current target instead would rank
    /// a fallback above the user's choice.
    fn handback(&self) -> Option<&str> {
        match self.selection {
            DeviceSelection::Follow(Follow::Active) => self.history.first().map(|c| &c.name),
            _ => None,
        }
        .or(self.target.as_ref())
        .map(String::as_str)
    }

    fn set_target(&mut self, node: &NodeInfo, card: Option<&str>) {
        if self.target_card.as_deref() != card {
            self.target_card = card.map(str::to_owned);
        }
        if self.target.as_ref() != Some(&node.name) {
            log::info!(
                "{:?} device: {} ({})",
                self.spec.kind,
                node.description,
                node.name
            );
            self.target = Some(node.name.clone());
        }
    }

    /// Tells the application about the target once its ports are known,
    /// and again whenever the target or its layout changes.
    fn report_target(&mut self, node: &NodeInfo, layout: &ChannelLayout) {
        let reported = self
            .reported_target
            .as_ref()
            .is_some_and(|(name, l)| *name == node.name && l == layout);
        if layout.is_empty() || reported {
            return;
        }
        (self.events)(Event::Device {
            kind: self.spec.kind,
            name: node.name.clone(),
            description: node.description.clone(),
            layout: layout.clone(),
        });
        self.reported_target = Some((node.name.clone(), layout.clone()));
    }

    /// While the pipeline is off: hands the system default to the target, so
    /// streams move to it, then removes OxiTone's nodes one confirmed step at
    /// a time (unlink, filter, virtual node), as when the layout changes.
    fn retire_all(&mut self, graph: &Graph, defaults: &DefaultDevice, metadata: Option<&Metadata>) {
        if let (Some(metadata), Some(device)) = (metadata, self.handback()) {
            if defaults.configured.as_deref() == Some(self.spec.node_name) {
                self.set_default(metadata, device);
            }
        }
        if self.chain.is_some() || !self.links.is_empty() {
            self.retire_chain(graph);
        } else if self.removed_filter.is_none() {
            self.virtual_node = None;
            if !self.enabled {
                self.controller.release();
            }
        }
    }

    /// Removes OxiTone's nodes whose channel layout no longer matches the
    /// device, one step per round, each waiting for the registry to confirm
    /// the previous one: unlink the filter, destroy it, then destroy the
    /// virtual node. The order guarantees OxiTone never holds a proxy for a
    /// link the server already removed together with its node; dropping such
    /// a proxy would destroy the link a second time (see [`Owned`]).
    /// Returns whether nothing is left to remove.
    fn retire_mismatched(&mut self, graph: &Graph, layout: &ChannelLayout) -> bool {
        let chain_stale = self
            .chain
            .as_ref()
            .is_some_and(|c| c.filter.layout() != layout);
        let node_stale = self
            .virtual_node
            .as_ref()
            .is_some_and(|v| &v.layout != layout);
        if chain_stale || (node_stale && self.chain.is_some()) {
            self.retire_chain(graph);
            return false;
        }
        if node_stale {
            if self.removed_filter.is_none() {
                let retired = self.virtual_node.take();
                if self.spec.cancels_device_volume {
                    self.carried_volume = retired
                        .and_then(|v| v.node.global_id.get())
                        .and_then(|id| graph.volume(id));
                }
            }
            return false;
        }
        self.removed_filter.is_none()
    }

    /// One step towards removing the filter: unlink it, then destroy it once
    /// the registry shows no links on it any more.
    fn retire_chain(&mut self, graph: &Graph) {
        if !self.links.is_empty() {
            self.drop_links();
            return;
        }
        let Some(slot) = self.chain.as_ref() else {
            return;
        };
        match slot.filter.node_id() {
            Some(id) if graph.node_has_links(id) => {}
            id => {
                self.removed_filter = id;
                self.chain = None;
                // Without a node id there is no removal event to wait for.
                if id.is_none() {
                    self.scheduler.request();
                }
            }
        }
    }

    /// Creates the virtual sink or source if there is none. Streams using a
    /// replaced node are moved by the session manager to the new one, which
    /// has the same node name and is the configured default.
    fn create_virtual_node(&mut self, layout: &ChannelLayout) {
        if self.virtual_node.is_some() {
            return;
        }
        let spec = self.spec;
        let position = layout.to_property();
        // A virtual source's capture ports are the null sink's monitor
        // ports, so the source's own volume must apply to them.
        let mut props = properties! {
            "factory.name" => "support.null-audio-sink",
            "node.name" => spec.node_name,
            "node.description" => spec.node_description,
            "media.class" => spec.media_class,
            "audio.position" => position.as_str(),
            "monitor.channel-volumes" => "true",
            "node.virtual" => "true",
            "object.linger" => "false",
        };
        if spec.cancels_device_volume {
            // WirePlumber 0.5 restores a stored (or default 1.0) volume on
            // every new routeless Audio/* node, which can land after the
            // volume carried over from the device.
            props.insert("state.restore-props", "false");
        }
        match self.core.create_object::<Node>("adapter", &props) {
            Ok(node) => {
                log::info!("created {} with layout {position}", spec.node_name);
                self.virtual_node = Some(VirtualNode {
                    node: Owned::new(node, &self.scheduler),
                    layout: layout.clone(),
                });
                // A replacement for a new layout keeps the user's volume;
                // the new node would otherwise start at 100%.
                if let Some(gain) = self.carried_volume.take() {
                    self.set_virtual_volume(gain, layout.channels());
                }
            }
            Err(e) => log::error!("cannot create {}: {e}", spec.node_name),
        }
    }

    /// Creates the filter (ports follow the layout) if there is none.
    fn create_chain(&mut self, layout: &ChannelLayout) {
        if self.chain.is_some() {
            return;
        }
        let chain = self
            .controller
            .build(f64::from(INITIAL_RATE), MAX_FRAMES, layout);
        let scheduler = self.scheduler.clone();
        let (events, kind) = (self.events.clone(), self.spec.kind);
        let config = FilterConfig {
            node_name: self.spec.filter_name,
            description: self.spec.filter_description,
        };
        let rate_changed = self.rate_changed.clone();
        match DspFilter::new(
            &self.core,
            &config,
            layout.clone(),
            chain,
            rate_changed,
            move |state| {
                log::debug!("filter state: {state:?}");
                events(Event::Streaming {
                    kind,
                    streaming: state == FilterState::Streaming,
                });
                scheduler.request();
            },
        ) {
            Ok((filter, chain_sender)) => {
                self.chain = Some(ChainSlot {
                    filter,
                    chain_sender,
                    chain_rate: INITIAL_RATE,
                    latency: 0,
                });
                self.sync_latency();
            }
            Err(e) => log::error!("cannot create filter: {e}"),
        }
    }

    /// Rebuilds the chain off the audio thread when the graph rate differs
    /// from the rate it was prepared for. Until it arrives, the process
    /// callback passes audio through unchanged. Called when the rate signal
    /// was raised.
    pub fn update_chain_rate(&mut self) {
        let Some(slot) = self.chain.as_mut() else {
            return;
        };
        let Some(rate) = slot.filter.observed_rate() else {
            return;
        };
        if rate == slot.chain_rate {
            return;
        }
        let chain = self
            .controller
            .build(f64::from(rate), MAX_FRAMES, slot.filter.layout());
        slot.chain_sender.send(chain);
        log::info!("{:?} chain prepared for {rate} Hz", self.spec.kind);
        slot.chain_rate = rate;
        // Latencies given in time (a lookahead) change in frames with the rate.
        self.sync_latency();
        (self.events)(Event::SampleRate {
            kind: self.spec.kind,
            rate,
        });
    }

    /// The links of the whole path, or nothing until every port involved
    /// has appeared:
    /// - output: virtual sink monitor → filter → device playback ports;
    /// - input: device capture ports → filter → virtual source inputs.
    ///
    /// The device is always a target from [`Self::select_target`], so
    /// neither path can start or end at an OxiTone node or a sink monitor.
    fn desired_links(
        &self,
        graph: &Graph,
        virtual_node: u32,
        filter: u32,
        device: u32,
        channels: usize,
    ) -> Vec<(u32, u32)> {
        let kind = self.spec.kind;
        let (upstream, downstream) = match kind {
            PipelineKind::Output => (
                graph.ports(virtual_node, PortDirection::Out, true),
                graph.device_ports(device, kind),
            ),
            PipelineKind::Input => (
                graph.device_ports(device, kind),
                graph.ports(virtual_node, PortDirection::In, false),
            ),
        };
        let filter_in = graph.ports(filter, PortDirection::In, false);
        let filter_out = graph.ports(filter, PortDirection::Out, false);
        if [&upstream, &filter_in, &filter_out, &downstream]
            .iter()
            .any(|p| p.len() != channels)
        {
            return Vec::new();
        }
        let mut links = match_ports(&upstream, &filter_in);
        links.extend(match_ports(&filter_out, &downstream));
        links
    }

    fn apply_links(&mut self, desired: Vec<(u32, u32)>) {
        let stale: Vec<(u32, u32)> = self
            .links
            .keys()
            .filter(|pair| !desired.contains(pair))
            .copied()
            .collect();
        for pair in stale {
            self.links.remove(&pair);
        }
        for (output, input) in desired {
            if self.links.contains_key(&(output, input)) {
                continue;
            }
            let props = properties! {
                "link.output.port" => output.to_string(),
                "link.input.port" => input.to_string(),
                "object.linger" => "false",
            };
            match self.core.create_object::<Link>("link-factory", &props) {
                Ok(link) => {
                    self.links
                        .insert((output, input), Owned::new(link, &self.scheduler));
                }
                Err(e) => log::error!("cannot link {output} → {input}: {e}"),
            }
        }
    }

    fn drop_links(&mut self) {
        self.links.clear();
    }

    /// Sets the virtual node's volume, as `pactl set-sink-volume` would.
    fn set_virtual_volume(&self, gain: f32, channels: usize) {
        let Some(virtual_node) = &self.virtual_node else {
            return;
        };
        let Some(bytes) = props_pod(gain, channels) else {
            log::warn!("cannot build the volume parameter");
            return;
        };
        if let Some(pod) = Pod::from_bytes(&bytes) {
            virtual_node.node.proxy.set_param(ParamType::Props, 0, pod);
        }
    }

    fn set_default(&self, metadata: &Metadata, name: &str) {
        let value = serde_json::json!({ "name": name }).to_string();
        metadata.set_property(
            0,
            self.spec.configured_default_key,
            Some("Spa:String:JSON"),
            Some(&value),
        );
    }

    /// Teardown, stage 1: hands the default back to the device, so
    /// streams move to it, and unlinks the filter.
    pub fn teardown_links(&mut self, defaults: &Defaults, metadata: Option<&Metadata>) {
        // Only while OxiTone holds it: a pipeline that is off must not
        // overwrite the user's choice.
        let held = defaults.get(self.spec.kind).configured.as_deref() == Some(self.spec.node_name);
        if let (Some(metadata), Some(device), true) = (metadata, self.handback(), held) {
            self.set_default(metadata, device);
        }
        self.drop_links();
    }

    /// Teardown, stage 2, after the server has processed stage 1.
    pub fn teardown_chain(&mut self) {
        self.chain = None;
    }

    /// Teardown, stage 3, after the server has processed stage 2.
    pub fn teardown_node(&mut self) {
        self.virtual_node = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_default_metadata_values() {
        assert_eq!(
            parse_default_name(Some(r#"{"name":"alsa_output.pci"}"#)).as_deref(),
            Some("alsa_output.pci")
        );
        assert_eq!(parse_default_name(Some("not json")), None);
        assert_eq!(parse_default_name(None), None);
    }

    #[test]
    fn defaults_are_kept_per_kind() {
        let mut d = Defaults::default();
        assert!(d.update(Some("default.audio.source"), Some(r#"{"name":"mic"}"#)));
        assert!(d.update(
            Some("default.configured.audio.sink"),
            Some(r#"{"name":"oxitone_output"}"#)
        ));
        assert!(!d.update(Some("default.video.source"), Some(r#"{"name":"cam"}"#)));
        assert_eq!(d.get(PipelineKind::Input).effective.as_deref(), Some("mic"));
        assert_eq!(d.get(PipelineKind::Input).configured, None);
        assert_eq!(
            d.get(PipelineKind::Output).configured.as_deref(),
            Some("oxitone_output")
        );
        assert!(d.update(None, None));
        assert_eq!(d.get(PipelineKind::Input).effective, None);
    }

    const OUT: PipelineKind = PipelineKind::Output;
    const CARD: &str = "alsa_card.pci";

    fn sink(id: u32, name: &str, priority: i64, route: Option<(u32, i32)>) -> NodeInfo {
        NodeInfo {
            id,
            name: name.into(),
            description: String::new(),
            media_class: "Audio/Sink".into(),
            priority,
            card: route.map(|r| r.0),
            profile_device: route.map(|r| r.1),
        }
    }

    /// Speakers and a headphone jack on one card (separate nodes, as with
    /// UCM), plus OxiTone's own sink holding the default.
    fn laptop() -> Graph {
        let mut g = Graph::default();
        g.insert_card(9, CARD.into());
        g.set_card_classes(9, vec!["Audio/Sink".into()]);
        g.insert_node(sink(1, "oxitone_output", 0, None));
        g.insert_node(sink(2, "speakers", 1000, Some((9, 0))));
        g.insert_node(sink(3, "headphones", 900, Some((9, 1))));
        g
    }

    fn held() -> DefaultDevice {
        DefaultDevice {
            effective: Some("oxitone_output".into()),
            configured: Some("oxitone_output".into()),
        }
    }

    fn name(node: Option<&NodeInfo>) -> Option<&str> {
        node.map(|n| n.name.as_str())
    }

    fn choices(names: &[&str]) -> Vec<Choice> {
        names.iter().map(|n| Choice::new(n)).collect()
    }

    #[test]
    fn the_active_device_is_the_latest_choice_that_is_plugged_in() {
        let mut g = laptop();
        let history = choices(&["bluetooth", "headphones"]);
        let pick = |g: &Graph| {
            active_device(g, OUT, &held(), &history, Some(("speakers", Some(CARD))))
                .map(|n| n.name.clone())
        };
        assert_eq!(pick(&g).as_deref(), Some("headphones"));
        // Unplugging the jack moves to the current target, the speakers.
        g.set_route_available(9, 1, false);
        assert_eq!(pick(&g).as_deref(), Some("speakers"));
        // Connecting the earlier choice takes it back.
        g.insert_node(sink(4, "bluetooth", 500, None));
        assert_eq!(pick(&g).as_deref(), Some("bluetooth"));
    }

    #[test]
    fn without_a_usable_choice_the_active_device_falls_back_by_priority() {
        let mut g = laptop();
        assert_eq!(
            name(active_device(&g, OUT, &held(), &[], None)),
            Some("speakers")
        );
        assert_eq!(
            name(active_device(
                &g,
                OUT,
                &held(),
                &[],
                Some(("headphones", None))
            )),
            Some("headphones")
        );
        g.set_route_available(9, 0, false);
        assert_eq!(
            name(active_device(&g, OUT, &held(), &[], None)),
            Some("headphones")
        );
        g.set_route_available(9, 1, false);
        assert_eq!(
            name(active_device(&g, OUT, &held(), &[], None)),
            Some("speakers")
        );
    }

    #[test]
    fn a_real_effective_default_is_the_session_managers_own_choice() {
        let g = laptop();
        let defaults = DefaultDevice {
            effective: Some("headphones".into()),
            configured: Some("speakers".into()),
        };
        assert_eq!(
            name(active_device(
                &g,
                OUT,
                &defaults,
                &choices(&["speakers"]),
                None
            )),
            Some("headphones")
        );
    }

    /// A 7.1 card switched to stereo, with an HDMI sink of higher priority
    /// on another card, which the user once chose.
    #[test]
    fn a_profile_change_is_followed_to_the_cards_new_device() {
        let mut g = Graph::default();
        g.insert_card(9, CARD.into());
        g.set_card_classes(9, vec!["Audio/Sink".into()]);
        g.insert_card(8, "alsa_card.hdmi".into());
        g.insert_node(sink(2, "analog-surround-71", 1000, Some((9, 0))));
        g.insert_node(sink(5, "hdmi", 2000, Some((8, 0))));
        let mut history = choices(&["analog-surround-71", "hdmi"]);
        update_choices(&mut history, &g, OUT);
        assert_eq!(history[0].card.as_deref(), Some(CARD));
        let target = Some(("analog-surround-71", Some(CARD)));

        // The old node is gone and the new one is not there yet: wait
        // rather than detour through HDMI.
        g.remove(2);
        update_choices(&mut history, &g, OUT);
        assert_eq!(history[0].name, "analog-surround-71");
        assert_eq!(active_device(&g, OUT, &held(), &history, target), None);

        g.insert_node(sink(3, "analog-stereo", 1000, Some((9, 0))));
        assert_eq!(
            name(active_device(&g, OUT, &held(), &history, target)),
            Some("analog-stereo")
        );
        // The choice now names the new device, for the hand-back.
        update_choices(&mut history, &g, OUT);
        assert_eq!(history[0].name, "analog-stereo");

        // The same holds for the target alone.
        assert_eq!(
            name(active_device(&g, OUT, &held(), &[], target)),
            Some("analog-stereo")
        );
    }

    #[test]
    fn a_chosen_device_follows_its_card_and_stays_chosen_while_unplugged() {
        let mut g = laptop();
        let chosen = ChosenDevice {
            name: "headphones".into(),
            card: Some(CARD.into()),
            description: None,
        };
        g.set_route_available(9, 1, false);
        // Picked by the user, so used even while unplugged.
        assert!(matches!(
            chosen_device(&g, OUT, &chosen),
            Resolution::Device(n) if n.name == "headphones"
        ));
        g.remove(2);
        g.remove(3);
        assert_eq!(chosen_device(&g, OUT, &chosen), Resolution::Pending);
        g.insert_node(sink(4, "hdmi-surround", 1000, Some((9, 0))));
        assert!(matches!(
            chosen_device(&g, OUT, &chosen),
            Resolution::Device(n) if n.name == "hdmi-surround"
        ));
        // Without a card, a missing device leaves the choice to the active
        // device.
        assert_eq!(
            chosen_device(&g, OUT, &ChosenDevice::named("headphones")),
            Resolution::Skip
        );
    }

    #[test]
    fn a_profile_without_the_device_falls_back() {
        let mut g = laptop();
        let history = choices(&["speakers"]);
        let mut history = history;
        update_choices(&mut history, &g, OUT);
        g.remove(2);
        g.remove(3);
        g.insert_node(sink(5, "usb_dac", 100, None));
        assert_eq!(active_device(&g, OUT, &held(), &history, None), None);
        // The card switched to an input-only or "off" profile.
        g.set_card_classes(9, vec!["Audio/Source".into()]);
        assert_eq!(
            name(active_device(&g, OUT, &held(), &history, None)),
            Some("usb_dac")
        );
        // The card itself is gone.
        g.set_card_classes(9, vec!["Audio/Sink".into()]);
        g.remove(9);
        assert_eq!(
            name(active_device(&g, OUT, &held(), &history, None)),
            Some("usb_dac")
        );
    }

    /// Re-creating OxiTone Output for a new layout leaves the configured
    /// default naming it while the session manager stands in another
    /// device. Following that device looped between two layouts.
    #[test]
    fn a_stand_in_for_oxitones_own_node_is_not_a_choice() {
        let mut g = laptop();
        g.remove(1);
        g.insert_node(sink(5, "scarlett", 1500, None));
        let recreating = DefaultDevice {
            effective: Some("scarlett".into()),
            configured: Some("oxitone_output".into()),
        };
        assert_eq!(
            name(active_device(
                &g,
                OUT,
                &recreating,
                &choices(&["headphones"]),
                None
            )),
            Some("headphones")
        );
        assert_eq!(
            name(default_device(&g, OUT, &recreating, Some("speakers"))),
            Some("speakers")
        );
    }

    #[test]
    fn choices_move_to_the_front_and_own_nodes_are_skipped() {
        let mut history = Vec::new();
        for name in ["a", "b", "oxitone_output", "a"] {
            remember(&mut history, name);
        }
        assert_eq!(history, choices(&["a", "b"]));
        for i in 0..HISTORY_LEN + 4 {
            remember(&mut history, &i.to_string());
        }
        assert_eq!(history.len(), HISTORY_LEN);
        assert_eq!(history[0].name, (HISTORY_LEN + 3).to_string());
    }

    #[test]
    fn renamed_choices_are_merged() {
        let mut g = laptop();
        let mut history = choices(&["speakers", "stereo"]);
        update_choices(&mut history, &g, OUT);
        g.remove(2);
        g.remove(3);
        g.insert_node(sink(4, "stereo", 1000, Some((9, 0))));
        update_choices(&mut history, &g, OUT);
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].name, "stereo");
    }

    #[test]
    fn following_the_default_keeps_the_target_and_ignores_hotplug() {
        let mut g = laptop();
        g.set_route_available(9, 1, false);
        assert_eq!(
            name(default_device(&g, OUT, &held(), Some("headphones"))),
            Some("headphones")
        );
        g.insert_node(sink(4, "usb_dac", 2000, None));
        assert_eq!(
            name(default_device(&g, OUT, &held(), Some("speakers"))),
            Some("speakers")
        );
        assert_eq!(
            name(default_device(&g, OUT, &held(), None)),
            Some("usb_dac")
        );
    }
}
