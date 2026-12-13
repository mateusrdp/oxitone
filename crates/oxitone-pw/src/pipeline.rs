//! The output pipeline: apps → "OxiTone Output" → chain → device.
//!
//! [`OutputPipeline::reconcile`] compares the desired graph (derived from the
//! current registry snapshot and default-device metadata) with the objects
//! OxiTone owns and creates or destroys only what differs. It is idempotent
//! and runs after every coalesced batch of registry changes, so ports
//! appearing one by one, devices being unplugged and layout changes all go
//! through the same path.

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;

use oxitone_core::{Chain, ChainController, ChannelLayout, Profile, StateSender};
use pipewire::core::CoreRc;
use pipewire::link::Link;
use pipewire::metadata::Metadata;
use pipewire::node::Node;
use pipewire::properties::properties;
use pipewire::proxy::{ProxyListener, ProxyT};

use crate::engine::{Device, Event, Scheduler};
use crate::filter::{DspFilter, FilterConfig};
use crate::graph::{Graph, NodeInfo, PortDirection, match_ports};

pub const OUTPUT_SINK_NAME: &str = "oxitone_output";
pub const OUTPUT_SINK_DESCRIPTION: &str = "OxiTone Output";
pub const OUTPUT_FILTER_NAME: &str = "oxitone_output_chain";
pub const OUTPUT_FILTER_DESCRIPTION: &str = "OxiTone Output Chain";

const DEFAULT_SINK_KEY: &str = "default.configured.audio.sink";
/// Rate assumed until the process callback has reported the real one.
const INITIAL_RATE: u32 = 48_000;
/// Largest quantum PipeWire allows by default; only informs `prepare`.
const MAX_FRAMES: usize = 8192;

/// Default-device state from the `default` metadata.
#[derive(Debug, Default)]
pub struct Defaults {
    /// Effective default sink (`default.audio.sink`).
    pub sink: Option<String>,
    /// User-configured default sink (`default.configured.audio.sink`).
    pub configured_sink: Option<String>,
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
    // Kept alive for the listener, which is attached to it.
    _proxy: P,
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
            _proxy: proxy,
            global_id,
            dead,
            _listener: listener,
        }
    }
}

struct VirtualSink {
    node: Owned<Node>,
    layout: ChannelLayout,
}

struct ChainSlot {
    filter: DspFilter,
    chain_sender: StateSender<Chain>,
    chain_rate: u32,
}

pub struct OutputPipeline {
    core: CoreRc,
    scheduler: Rc<Scheduler>,
    events: Rc<dyn Fn(Event)>,
    /// Builds chains and keeps the current one in sync with the profile.
    controller: ChainController,
    /// Name of the device the chain plays to.
    target: Option<String>,
    /// Device chosen in the app; `None` follows the system default.
    pinned: Option<String>,
    /// Whether the pipeline is on. While off, OxiTone's nodes are removed
    /// and the system default goes back to the target device.
    enabled: bool,
    /// Device list last reported to the application.
    devices: Vec<Device>,
    /// Target and layout last reported to the application.
    reported_target: Option<(String, ChannelLayout)>,
    sink: Option<VirtualSink>,
    chain: Option<ChainSlot>,
    /// Node id of a filter that was destroyed but whose removal the
    /// registry has not confirmed yet.
    removed_filter: Option<u32>,
    links: HashMap<(u32, u32), Owned<Link>>,
}

impl OutputPipeline {
    pub fn new(
        core: CoreRc,
        scheduler: Rc<Scheduler>,
        events: Rc<dyn Fn(Event)>,
        controller: ChainController,
        pinned: Option<String>,
        enabled: bool,
    ) -> Self {
        OutputPipeline {
            core,
            scheduler,
            events,
            controller,
            target: None,
            pinned,
            enabled,
            devices: Vec::new(),
            reported_target: None,
            sink: None,
            chain: None,
            removed_filter: None,
            links: HashMap::new(),
        }
    }

    /// Applies a profile to the running chain (and to chains built later).
    /// New coefficients reach the audio thread lock-free and crossfade in.
    pub fn set_profile(&mut self, profile: Profile) {
        self.controller.set_profile(profile);
    }

    /// Plays to `device`, or follows the system default with `None`. Takes
    /// effect at the next reconciliation.
    pub fn set_device(&mut self, device: Option<String>) {
        self.pinned = device;
    }

    /// Turns the pipeline on or off. Takes effect at the next
    /// reconciliation.
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    pub fn reconcile(&mut self, graph: &Graph, defaults: &Defaults, metadata: Option<&Metadata>) {
        self.links.retain(|_, l| !l.dead.get());
        if self.sink.as_ref().is_some_and(|s| s.node.dead.get()) {
            self.sink = None;
        }

        if self
            .removed_filter
            .is_some_and(|id| graph.node(id).is_none())
        {
            self.removed_filter = None;
        }
        self.report_devices(graph);
        let target = self.select_target(graph, defaults);
        if let Some(target) = target {
            self.report_target(target, graph.sink_layout(target.id));
        }
        if !self.enabled {
            self.retire_all(graph, defaults, metadata);
            return;
        }
        let Some(target) = target else {
            self.drop_links();
            return;
        };
        let layout = graph.sink_layout(target.id);
        if layout.is_empty() {
            // Ports not announced yet; the next registry batch retriggers.
            return;
        }

        if !self.retire_mismatched(graph, &layout) {
            return;
        }
        self.create_sink(&layout);
        self.create_chain(&layout);
        self.update_chain_rate();

        let (Some(sink_id), Some(filter_id)) = (
            self.sink.as_ref().and_then(|s| s.node.global_id.get()),
            self.chain.as_ref().and_then(|c| c.filter.node_id()),
        ) else {
            return;
        };
        let desired = desired_links(graph, sink_id, filter_id, target.id, layout.channels());
        // Take the default, which makes WirePlumber move streams to the
        // sink, only once the whole path to the device is linked; otherwise
        // turning the pipeline on plays into a sink with no path for a moment.
        let path_ready = !desired.is_empty()
            && desired
                .iter()
                .all(|&(output, input)| graph.link_between(output, input).is_some());
        self.apply_links(desired);

        if let Some(metadata) = metadata {
            if path_ready && defaults.configured_sink.as_deref() != Some(OUTPUT_SINK_NAME) {
                set_default_sink(metadata, OUTPUT_SINK_NAME);
            }
        }
    }

    /// Sends the selectable devices to the application when they change.
    fn report_devices(&mut self, graph: &Graph) {
        let mut devices: Vec<Device> = graph
            .device_sinks()
            .map(|n| Device {
                name: n.name.clone(),
                description: n.description.clone(),
            })
            .collect();
        devices.sort_by(|a, b| a.description.cmp(&b.description));
        if devices != self.devices {
            (self.events)(Event::Devices(devices.clone()));
            self.devices = devices;
        }
    }

    /// Plays to the device pinned in the app while it exists. Otherwise
    /// follows the system default sink; while OxiTone's own sink is the
    /// default (the normal state), keeps the last real device, falling back
    /// to the highest-priority device if that disappears.
    fn select_target<'g>(&mut self, graph: &'g Graph, defaults: &Defaults) -> Option<&'g NodeInfo> {
        let is_device = |n: &&NodeInfo| n.is_sink() && !n.is_own();
        if let Some(pinned) = self.pinned.clone() {
            if let Some(node) = graph.node_by_name(&pinned).filter(is_device) {
                self.set_target(graph, pinned);
                return Some(node);
            }
        }
        if let Some(name) = &defaults.sink {
            if graph
                .node_by_name(name)
                .is_some_and(|n| n.is_sink() && !n.is_own())
            {
                self.set_target(graph, name.clone());
            }
        }
        let current = self
            .target
            .as_deref()
            .and_then(|t| graph.node_by_name(t))
            .filter(|n| n.is_sink() && !n.is_own());
        if current.is_some() {
            return current;
        }
        let fallback = graph.device_sinks().max_by_key(|n| n.priority)?;
        self.set_target(graph, fallback.name.clone());
        Some(fallback)
    }

    fn set_target(&mut self, graph: &Graph, name: String) {
        if self.target.as_ref() != Some(&name) {
            let node = graph.node_by_name(&name).expect("checked by caller");
            log::info!("output device: {} ({})", node.description, node.name);
            self.target = Some(name);
        }
    }

    /// Tells the application about the target once its ports are known,
    /// and again whenever the target or its layout changes.
    fn report_target(&mut self, node: &NodeInfo, layout: ChannelLayout) {
        if layout.is_empty() {
            return;
        }
        let current = (node.name.clone(), layout);
        if self.reported_target.as_ref() != Some(&current) {
            (self.events)(Event::OutputDevice {
                name: node.name.clone(),
                description: node.description.clone(),
                layout: current.1.clone(),
            });
            self.reported_target = Some(current);
        }
    }

    /// While the pipeline is off: hands the system default to the target, so
    /// streams move to it, then removes OxiTone's nodes one confirmed step at
    /// a time (unlink, filter, sink), as when the layout changes.
    fn retire_all(&mut self, graph: &Graph, defaults: &Defaults, metadata: Option<&Metadata>) {
        if let (Some(metadata), Some(target)) = (metadata, &self.target) {
            if defaults.configured_sink.as_deref() == Some(OUTPUT_SINK_NAME) {
                set_default_sink(metadata, target);
            }
        }
        if self.chain.is_some() || !self.links.is_empty() {
            self.retire_chain(graph);
        } else if self.removed_filter.is_none() {
            self.sink = None;
        }
    }

    /// Removes OxiTone's nodes whose channel layout no longer matches the
    /// device, one step per round, each waiting for the registry to confirm
    /// the previous one: unlink the filter, destroy it, then destroy the
    /// virtual sink. The order guarantees OxiTone never holds a proxy for a
    /// link the server already removed together with its node; dropping such
    /// a proxy would destroy the link a second time (see [`Owned`]).
    /// Returns whether nothing is left to remove.
    fn retire_mismatched(&mut self, graph: &Graph, layout: &ChannelLayout) -> bool {
        let chain_stale = self
            .chain
            .as_ref()
            .is_some_and(|c| c.filter.layout() != layout);
        let sink_stale = self.sink.as_ref().is_some_and(|s| &s.layout != layout);
        if chain_stale || (sink_stale && self.chain.is_some()) {
            self.retire_chain(graph);
            return false;
        }
        if sink_stale {
            if self.removed_filter.is_none() {
                self.sink = None;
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

    /// Creates the virtual sink if there is none. Streams playing to a
    /// replaced sink are moved by the session manager to the new one, which
    /// has the same node name and is the configured default.
    fn create_sink(&mut self, layout: &ChannelLayout) {
        if self.sink.is_some() {
            return;
        }
        let position = layout.to_property();
        let props = properties! {
            "factory.name" => "support.null-audio-sink",
            "node.name" => OUTPUT_SINK_NAME,
            "node.description" => OUTPUT_SINK_DESCRIPTION,
            "media.class" => "Audio/Sink",
            "audio.position" => position.as_str(),
            "monitor.channel-volumes" => "true",
            "node.virtual" => "true",
            "object.linger" => "false",
        };
        match self.core.create_object::<Node>("adapter", &props) {
            Ok(node) => {
                log::info!("created {OUTPUT_SINK_NAME} with layout {position}");
                self.sink = Some(VirtualSink {
                    node: Owned::new(node, &self.scheduler),
                    layout: layout.clone(),
                });
            }
            Err(e) => log::error!("cannot create virtual sink: {e}"),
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
        let config = FilterConfig {
            node_name: OUTPUT_FILTER_NAME,
            description: OUTPUT_FILTER_DESCRIPTION,
        };
        match DspFilter::new(&self.core, &config, layout.clone(), chain, move |state| {
            log::debug!("filter state: {state:?}");
            scheduler.request();
        }) {
            Ok((filter, chain_sender)) => {
                self.chain = Some(ChainSlot {
                    filter,
                    chain_sender,
                    chain_rate: INITIAL_RATE,
                });
            }
            Err(e) => log::error!("cannot create filter: {e}"),
        }
    }

    /// Rebuilds the chain off the audio thread when the graph rate differs
    /// from the rate it was prepared for. Until it arrives, the process
    /// callback passes audio through unchanged.
    fn update_chain_rate(&mut self) {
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
        log::info!("chain prepared for {rate} Hz");
        slot.chain_rate = rate;
        (self.events)(Event::SampleRate(rate));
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

    /// Teardown, stage 1: hands the default back to the device, so
    /// streams move to it, and unlinks the filter.
    pub fn teardown_links(&mut self, metadata: Option<&Metadata>) {
        if let (Some(metadata), Some(target)) = (metadata, &self.target) {
            set_default_sink(metadata, target);
        }
        self.drop_links();
    }

    /// Teardown, stage 2, after the server has processed stage 1.
    pub fn teardown_chain(&mut self) {
        self.chain = None;
    }

    /// Teardown, stage 3, after the server has processed stage 2.
    pub fn teardown_sink(&mut self) {
        self.sink = None;
    }
}

fn set_default_sink(metadata: &Metadata, name: &str) {
    let value = serde_json::json!({ "name": name }).to_string();
    metadata.set_property(0, DEFAULT_SINK_KEY, Some("Spa:String:JSON"), Some(&value));
}

/// Links sink monitor → filter inputs and filter outputs → device, or
/// nothing until every port involved has appeared.
fn desired_links(
    graph: &Graph,
    sink: u32,
    filter: u32,
    device: u32,
    channels: usize,
) -> Vec<(u32, u32)> {
    let monitor = graph.ports(sink, PortDirection::Out, true);
    let filter_in = graph.ports(filter, PortDirection::In, false);
    let filter_out = graph.ports(filter, PortDirection::Out, false);
    let device_in = graph.ports(device, PortDirection::In, false);
    if [&monitor, &filter_in, &filter_out, &device_in]
        .iter()
        .any(|p| p.len() != channels)
    {
        return Vec::new();
    }
    let mut links = match_ports(&monitor, &filter_in);
    links.extend(match_ports(&filter_out, &device_in));
    links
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
}
