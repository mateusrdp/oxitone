//! Which device a pipeline uses: the system's default devices, the user's
//! past choices, and the rules that turn them into one device (D70, D72, D73).
//!
//! Pure functions over a [`Graph`] snapshot, called from
//! [`crate::pipeline::Pipeline::reconcile`].

use oxitone_core::{ChosenDevice, PipelineKind};

use crate::graph::{CardDevice, Graph, NodeInfo, OWN_NODE_PREFIX};
use crate::pipeline::{INPUT, OUTPUT};

/// Past system default choices kept for following the active device.
const HISTORY_LEN: usize = 16;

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
pub struct Choice {
    pub name: String,
    pub card: Option<String>,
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
pub enum Resolution<'g> {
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
pub fn chosen_device<'g>(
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
pub fn active_device<'g>(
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
pub fn remember(history: &mut Vec<Choice>, name: &str) {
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
pub fn update_choices(history: &mut Vec<Choice>, graph: &Graph, kind: PipelineKind) {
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
pub fn default_device<'g>(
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
