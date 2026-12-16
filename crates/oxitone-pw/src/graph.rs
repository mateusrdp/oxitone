//! Registry model: the nodes, ports and links OxiTone cares about, plus the
//! pure logic that decides which links should exist.

use std::collections::BTreeMap;

use oxitone_core::{ChannelLayout, ChannelPosition, PipelineKind};

/// Prefix of every node OxiTone creates; such nodes are never offered as
/// devices, which rules out feedback loops.
pub const OWN_NODE_PREFIX: &str = "oxitone_";

const SINK_CLASS: &str = "Audio/Sink";
const SOURCE_CLASSES: [&str; 2] = ["Audio/Source", "Audio/Source/Virtual"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeInfo {
    pub id: u32,
    pub name: String,
    pub description: String,
    pub media_class: String,
    /// `priority.session`, used to pick a fallback device.
    pub priority: i64,
    /// The card device and profile device (`device.id`,
    /// `card.profile.device`) whose route carries this node, if any.
    pub route: Option<(u32, i32)>,
}

impl NodeInfo {
    pub fn is_own(&self) -> bool {
        self.name.starts_with(OWN_NODE_PREFIX)
    }

    pub fn is_sink(&self) -> bool {
        self.media_class == SINK_CLASS
    }

    /// Capture devices. Sink monitors are ports of sink nodes, not nodes of
    /// their own, so requiring a source class excludes every monitor.
    pub fn is_source(&self) -> bool {
        SOURCE_CLASSES.contains(&self.media_class.as_str())
    }

    /// Whether a pipeline of `kind` may use this node as its device: a sink
    /// for output, a source for input, and never one of OxiTone's nodes.
    pub fn is_device_for(&self, kind: PipelineKind) -> bool {
        let class_fits = match kind {
            PipelineKind::Output => self.is_sink(),
            PipelineKind::Input => self.is_source(),
        };
        class_fits && !self.is_own()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PortDirection {
    In,
    Out,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortInfo {
    pub id: u32,
    pub node: u32,
    /// Index of the port within its node and direction (`port.id`).
    pub index: u32,
    pub direction: PortDirection,
    pub channel: Option<String>,
    pub monitor: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LinkInfo {
    pub id: u32,
    pub output_port: u32,
    pub input_port: u32,
}

/// Snapshot of the relevant part of the PipeWire graph.
#[derive(Debug, Default)]
pub struct Graph {
    nodes: BTreeMap<u32, NodeInfo>,
    ports: BTreeMap<u32, PortInfo>,
    links: BTreeMap<u32, LinkInfo>,
    /// Linear gain each watched sink applies, once it has reported one.
    volumes: BTreeMap<u32, f32>,
    /// Route availability per card device, by profile device.
    routes: BTreeMap<u32, BTreeMap<i32, bool>>,
}

impl Graph {
    pub fn insert_node(&mut self, node: NodeInfo) {
        self.nodes.insert(node.id, node);
    }

    pub fn insert_port(&mut self, port: PortInfo) {
        self.ports.insert(port.id, port);
    }

    pub fn insert_link(&mut self, link: LinkInfo) {
        self.links.insert(link.id, link);
    }

    /// Removes a global of any kind. Returns whether it was tracked.
    pub fn remove(&mut self, id: u32) -> bool {
        self.volumes.remove(&id);
        self.routes.remove(&id).is_some()
            || self.nodes.remove(&id).is_some()
            || self.ports.remove(&id).is_some()
            || self.links.remove(&id).is_some()
    }

    pub fn node(&self, id: u32) -> Option<&NodeInfo> {
        self.nodes.get(&id)
    }

    /// Records the gain a sink applies. Returns whether it changed.
    pub fn set_volume(&mut self, node: u32, gain: f32) -> bool {
        self.volumes.insert(node, gain) != Some(gain)
    }

    /// Takes a sink that reported no volume as unity. Returns whether it
    /// changed anything.
    pub fn settle_volume(&mut self, node: u32) -> bool {
        self.nodes.contains_key(&node) && !self.volumes.contains_key(&node) && {
            self.volumes.insert(node, 1.0);
            true
        }
    }

    /// The gain a sink applies; `None` until it has reported one.
    pub fn volume(&self, node: u32) -> Option<f32> {
        self.volumes.get(&node).copied()
    }

    /// Records whether a card device's route for `profile_device` is
    /// available. Returns whether it changed.
    pub fn set_route_available(
        &mut self,
        device: u32,
        profile_device: i32,
        available: bool,
    ) -> bool {
        self.routes
            .entry(device)
            .or_default()
            .insert(profile_device, available)
            != Some(available)
    }

    /// Whether audio can reach the node: false only when its route is known
    /// to be unplugged. Nodes without a route (virtual devices, Bluetooth
    /// without routes) count as available, as in WirePlumber.
    pub fn is_available(&self, node: &NodeInfo) -> bool {
        let Some((device, profile_device)) = node.route else {
            return true;
        };
        self.routes
            .get(&device)
            .and_then(|r| r.get(&profile_device))
            .copied()
            .unwrap_or(true)
    }

    pub fn node_by_name(&self, name: &str) -> Option<&NodeInfo> {
        self.nodes.values().find(|n| n.name == name)
    }

    /// Nodes that may be selected as devices of a `kind` pipeline.
    pub fn devices(&self, kind: PipelineKind) -> impl Iterator<Item = &NodeInfo> {
        self.nodes.values().filter(move |n| n.is_device_for(kind))
    }

    /// Ports of `node` in one direction, ordered by port index. Monitor
    /// ports are selected with `monitor`.
    pub fn ports(&self, node: u32, direction: PortDirection, monitor: bool) -> Vec<&PortInfo> {
        let mut ports: Vec<&PortInfo> = self
            .ports
            .values()
            .filter(|p| p.node == node && p.direction == direction && p.monitor == monitor)
            .collect();
        ports.sort_by_key(|p| p.index);
        ports
    }

    /// The ports through which a device exchanges audio with a `kind`
    /// pipeline: a sink's playback ports, or a source's capture ports.
    pub fn device_ports(&self, node: u32, kind: PipelineKind) -> Vec<&PortInfo> {
        match kind {
            PipelineKind::Output => self.ports(node, PortDirection::In, false),
            PipelineKind::Input => self.capture_ports(node),
        }
    }

    /// Output ports of a source. A `support.null-audio-sink` virtual source
    /// flags its capture ports as monitor ports, so those count when the
    /// node has no other outputs.
    pub fn capture_ports(&self, node: u32) -> Vec<&PortInfo> {
        let ports = self.ports(node, PortDirection::Out, false);
        if ports.is_empty() {
            self.ports(node, PortDirection::Out, true)
        } else {
            ports
        }
    }

    /// Channel layout of a device as a `kind` pipeline sees it.
    pub fn device_layout(&self, node: u32, kind: PipelineKind) -> ChannelLayout {
        let positions = self
            .device_ports(node, kind)
            .iter()
            .enumerate()
            .map(|(i, p)| match &p.channel {
                Some(c) => c.parse().expect("infallible"),
                None => ChannelPosition::Other(format!("AUX{i}")),
            })
            .collect();
        ChannelLayout::new(positions)
    }

    /// Whether any link touches a port of `node`.
    pub fn node_has_links(&self, node: u32) -> bool {
        self.links.values().any(|l| {
            [l.output_port, l.input_port]
                .iter()
                .any(|p| self.ports.get(p).is_some_and(|p| p.node == node))
        })
    }

    /// Whether a link between the two ports exists.
    pub fn link_between(&self, output_port: u32, input_port: u32) -> Option<&LinkInfo> {
        self.links
            .values()
            .find(|l| l.output_port == output_port && l.input_port == input_port)
    }
}

/// Pairs output ports with input ports channel by channel. Ports match on
/// `audio.channel`; if the names do not line up one to one (unnamed or
/// duplicated channels), they are paired by index instead.
pub fn match_ports(outputs: &[&PortInfo], inputs: &[&PortInfo]) -> Vec<(u32, u32)> {
    let by_name: Vec<(u32, u32)> = outputs
        .iter()
        .filter_map(|o| {
            let channel = o.channel.as_ref()?;
            let mut candidates = inputs
                .iter()
                .filter(|i| i.channel.as_ref() == Some(channel));
            match (candidates.next(), candidates.next()) {
                (Some(i), None) => Some((o.id, i.id)),
                _ => None,
            }
        })
        .collect();
    if by_name.len() == outputs.len() && outputs.len() == inputs.len() {
        by_name
    } else {
        outputs
            .iter()
            .zip(inputs)
            .map(|(o, i)| (o.id, i.id))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn port(
        id: u32,
        node: u32,
        index: u32,
        dir: PortDirection,
        ch: &str,
        monitor: bool,
    ) -> PortInfo {
        PortInfo {
            id,
            node,
            index,
            direction: dir,
            channel: (!ch.is_empty()).then(|| ch.to_owned()),
            monitor,
        }
    }

    #[test]
    fn layout_comes_from_playback_ports_in_index_order() {
        let mut g = Graph::default();
        g.insert_node(NodeInfo {
            id: 10,
            name: "alsa_output.x".into(),
            description: "X".into(),
            media_class: "Audio/Sink".into(),
            priority: 0,
            route: None,
        });
        g.insert_port(port(12, 10, 1, PortDirection::In, "FR", false));
        g.insert_port(port(11, 10, 0, PortDirection::In, "FL", false));
        g.insert_port(port(13, 10, 0, PortDirection::Out, "FL", true));
        assert_eq!(
            g.device_layout(10, PipelineKind::Output),
            ChannelLayout::parse("FL,FR")
        );
    }

    #[test]
    fn source_layout_comes_from_capture_ports() {
        let mut g = Graph::default();
        g.insert_node(node(20, "alsa_input.mic", "Audio/Source"));
        g.insert_port(port(21, 20, 0, PortDirection::Out, "MONO", false));
        assert_eq!(
            g.device_layout(20, PipelineKind::Input),
            ChannelLayout::parse("MONO")
        );
        // A null-audio-sink virtual source has only monitor-flagged outputs.
        g.insert_node(node(30, "echo_cancel_source", "Audio/Source/Virtual"));
        g.insert_port(port(31, 30, 0, PortDirection::In, "FL", false));
        g.insert_port(port(32, 30, 1, PortDirection::In, "FR", false));
        g.insert_port(port(33, 30, 0, PortDirection::Out, "FL", true));
        g.insert_port(port(34, 30, 1, PortDirection::Out, "FR", true));
        assert_eq!(
            g.device_layout(30, PipelineKind::Input),
            ChannelLayout::parse("FL,FR")
        );
    }

    fn node(id: u32, name: &str, class: &str) -> NodeInfo {
        NodeInfo {
            id,
            name: name.into(),
            description: String::new(),
            media_class: class.into(),
            priority: 0,
            route: None,
        }
    }

    /// The feedback guarantee: neither pipeline can pick one of OxiTone's
    /// nodes, the input pipeline never picks a sink (whose monitor ports are
    /// the only way to capture playback), and the output pipeline never
    /// picks a source.
    #[test]
    fn devices_exclude_own_nodes_and_monitors() {
        let mut g = Graph::default();
        for (id, name, class) in [
            (1, "oxitone_output", "Audio/Sink"),
            (2, "oxitone_input", "Audio/Source/Virtual"),
            (3, "alsa_output.speakers", "Audio/Sink"),
            (4, "alsa_input.mic", "Audio/Source"),
            (5, "echo_cancel_source", "Audio/Source/Virtual"),
            (6, "firefox", "Stream/Output/Audio"),
        ] {
            g.insert_node(node(id, name, class));
        }
        let names = |kind| -> Vec<String> { g.devices(kind).map(|n| n.name.clone()).collect() };
        assert_eq!(names(PipelineKind::Output), ["alsa_output.speakers"]);
        assert_eq!(
            names(PipelineKind::Input),
            ["alsa_input.mic", "echo_cancel_source"]
        );
    }

    #[test]
    fn volumes_are_reported_changed_and_forgotten_with_the_node() {
        let mut g = Graph::default();
        g.insert_node(node(3, "alsa_output.speakers", "Audio/Sink"));
        assert_eq!(g.volume(3), None);
        assert!(g.set_volume(3, 0.343));
        assert!(!g.set_volume(3, 0.343));
        assert_eq!(g.volume(3), Some(0.343));
        assert!(g.remove(3));
        assert_eq!(g.volume(3), None);
    }

    #[test]
    fn only_a_known_unplugged_route_makes_a_node_unavailable() {
        let mut g = Graph::default();
        let headphones = NodeInfo {
            route: Some((40, 1)),
            ..node(41, "alsa_output.headphones", "Audio/Sink")
        };
        let virtual_sink = node(42, "virtual", "Audio/Sink");
        assert!(g.is_available(&headphones));
        assert!(g.set_route_available(40, 1, false));
        assert!(!g.set_route_available(40, 1, false));
        assert!(!g.is_available(&headphones));
        assert!(g.is_available(&virtual_sink));
        assert!(g.set_route_available(40, 1, true));
        assert!(g.is_available(&headphones));
        assert!(g.set_route_available(40, 1, false));
        assert!(g.remove(40));
        assert!(g.is_available(&headphones));
    }

    #[test]
    fn ports_match_by_channel_then_by_index() {
        let outs = [
            port(1, 0, 0, PortDirection::Out, "FL", false),
            port(2, 0, 1, PortDirection::Out, "FR", false),
        ];
        let ins = [
            port(3, 1, 0, PortDirection::In, "FR", false),
            port(4, 1, 1, PortDirection::In, "FL", false),
        ];
        let o: Vec<_> = outs.iter().collect();
        let i: Vec<_> = ins.iter().collect();
        assert_eq!(match_ports(&o, &i), vec![(1, 4), (2, 3)]);

        let unnamed = [
            port(5, 1, 0, PortDirection::In, "", false),
            port(6, 1, 1, PortDirection::In, "", false),
        ];
        let u: Vec<_> = unnamed.iter().collect();
        assert_eq!(match_ports(&o, &u), vec![(1, 5), (2, 6)]);
    }
}
