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
//! and layout changes all go through the same path. Everything here runs on
//! the `oxitone-pw` thread; [`crate::device`] chooses the device.
//!
//! UNTESTED: real sound cards, and layouts beyond stereo on a real device.
//! - Done: any channel layout, device volumes, profile changes and unplugged
//!   jacks are handled.
//! - Known: it works with null sinks and sources, and with the graphs in the
//!   unit tests.
//! - Unknown: how the drivers of real 5.1 and 7.1 devices report volume,
//!   ports and routes, and PipeWire versions other than those named in
//!   `docs/performance.md`.
//! - Left: the listening list at the end of `docs/plan.md`.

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
use pipewire::spa::param::ParamType;
use pipewire::spa::pod::Pod;

use crate::device::{
    Choice, DefaultDevice, Defaults, Resolution, active_device, chosen_device, default_device,
    remember, update_choices,
};
use crate::engine::{Device, Event, Scheduler};
use crate::filter::{DspFilter, FilterConfig, FilterState};
use crate::graph::{Graph, NodeInfo, PortDirection, match_ports};
use crate::owned::{Owned, Retries};
use crate::volume::{MIN_GAIN, props_pod};

/// Rate assumed until the process callback has reported the real one.
const INITIAL_RATE: u32 = 48_000;
/// Largest quantum PipeWire allows by default; only informs `prepare`.
const MAX_FRAMES: usize = 8192;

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
    pub default_key: &'static str,
    /// Metadata key of the configured default device, which OxiTone takes
    /// while the pipeline is on.
    pub configured_default_key: &'static str,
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
    retries: Rc<Retries>,
    /// Rate last reported to the application.
    reported_rate: Option<u32>,
}

impl Pipeline {
    pub fn new(
        spec: &'static Spec,
        core: CoreRc,
        scheduler: Rc<Scheduler>,
        events: Rc<dyn Fn(Event)>,
        controller: ChainController,
        selection: DeviceSelection,
        enabled: bool,
    ) -> Self {
        Pipeline {
            spec,
            core,
            scheduler,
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
            retries: Rc::default(),
            reported_rate: None,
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
                    node: Owned::new(node, &self.scheduler, &self.retries),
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
        let rate_changed = self.scheduler.rate_changed.clone();
        match DspFilter::new(
            &self.core,
            &config,
            layout.clone(),
            chain,
            MAX_FRAMES,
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
        // Also when the chain already has the rate: one built for a new
        // layout starts from an assumed one, which may be right.
        if self.reported_rate != Some(rate) {
            self.reported_rate = Some(rate);
            (self.events)(Event::SampleRate {
                kind: self.spec.kind,
                rate,
            });
        }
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
                    self.links.insert(
                        (output, input),
                        Owned::new(link, &self.scheduler, &self.retries),
                    );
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
