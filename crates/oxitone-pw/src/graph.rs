//! Registry model: the nodes, ports and links OxiTone cares about, plus the
//! pure logic that decides which links should exist.

use std::collections::BTreeMap;

use oxitone_core::{ChannelLayout, ChannelPosition};

/// Prefix of every node OxiTone creates; such nodes are never offered as
/// devices, which rules out feedback loops.
pub const OWN_NODE_PREFIX: &str = "oxitone_";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeInfo {
    pub id: u32,
    pub name: String,
    pub description: String,
    pub media_class: String,
    /// `priority.session`, used to pick a fallback device.
    pub priority: i64,
}

impl NodeInfo {
    pub fn is_own(&self) -> bool {
        self.name.starts_with(OWN_NODE_PREFIX)
    }

    pub fn is_sink(&self) -> bool {
        self.media_class == "Audio/Sink"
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
        self.nodes.remove(&id).is_some()
            || self.ports.remove(&id).is_some()
            || self.links.remove(&id).is_some()
    }

    pub fn node(&self, id: u32) -> Option<&NodeInfo> {
        self.nodes.get(&id)
    }

    pub fn node_by_name(&self, name: &str) -> Option<&NodeInfo> {
        self.nodes.values().find(|n| n.name == name)
    }

    /// Sinks that may be selected as output devices.
    pub fn device_sinks(&self) -> impl Iterator<Item = &NodeInfo> {
        self.nodes.values().filter(|n| n.is_sink() && !n.is_own())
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

    /// Channel layout of a sink, read from its playback ports.
    pub fn sink_layout(&self, node: u32) -> ChannelLayout {
        let positions = self
            .ports(node, PortDirection::In, false)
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
        });
        g.insert_port(port(12, 10, 1, PortDirection::In, "FR", false));
        g.insert_port(port(11, 10, 0, PortDirection::In, "FL", false));
        g.insert_port(port(13, 10, 0, PortDirection::Out, "FL", true));
        assert_eq!(g.sink_layout(10), ChannelLayout::parse("FL,FR"));
    }

    #[test]
    fn own_nodes_are_not_devices() {
        let mut g = Graph::default();
        for (id, name) in [(1, "oxitone_output"), (2, "alsa_output.y")] {
            g.insert_node(NodeInfo {
                id,
                name: name.into(),
                description: String::new(),
                media_class: "Audio/Sink".into(),
                priority: 0,
            });
        }
        let names: Vec<_> = g.device_sinks().map(|n| n.name.as_str()).collect();
        assert_eq!(names, ["alsa_output.y"]);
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
