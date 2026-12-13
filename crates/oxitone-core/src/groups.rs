//! Channel groups: which channels share one set of plugin settings.
//!
//! Groups are keyed by name, not by channel index, so a profile keeps
//! working on devices with other layouts: `"all"` when linked, a role such as
//! `"front"` or `"lfe"` when split by role, and the position name (`"FL"`,
//! `"AUX3"`) when split into individual channels. A channel whose group has
//! no settings of its own falls back to the broader groups it belongs to.

use std::borrow::Cow;

use serde::{Deserialize, Serialize};

use crate::layout::{ChannelLayout, ChannelPosition};

/// The group key used when every channel shares one set of settings.
pub const ALL: &str = "all";

/// How channels are split into groups.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Grouping {
    /// One group for every channel.
    #[default]
    Linked,
    /// Front pair, centre, LFE, surrounds, rears, and anything else.
    Roles,
    /// One group per channel position.
    Individual,
}

/// Speaker role of a channel position.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Role {
    Front,
    Center,
    Lfe,
    Surround,
    Rear,
    /// Positions without a speaker role (`AUXn` on pro-audio interfaces,
    /// height channels, unknown names).
    Other,
}

impl Role {
    pub const ALL: [Role; 6] = [
        Role::Front,
        Role::Center,
        Role::Lfe,
        Role::Surround,
        Role::Rear,
        Role::Other,
    ];

    pub fn of(position: &ChannelPosition) -> Role {
        match position.as_str() {
            "MONO" | "FL" | "FR" | "FLC" | "FRC" => Role::Front,
            "FC" => Role::Center,
            "LFE" | "LFE2" => Role::Lfe,
            "SL" | "SR" => Role::Surround,
            "RL" | "RR" | "RC" | "RLC" | "RRC" => Role::Rear,
            _ => Role::Other,
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Role::Front => "front",
            Role::Center => "center",
            Role::Lfe => "lfe",
            Role::Surround => "surround",
            Role::Rear => "rear",
            Role::Other => "other",
        }
    }
}

impl Grouping {
    /// The group `position` belongs to.
    pub fn group_key(self, position: &ChannelPosition) -> Cow<'_, str> {
        match self {
            Grouping::Linked => Cow::Borrowed(ALL),
            Grouping::Roles => Cow::Borrowed(Role::of(position).key()),
            Grouping::Individual => Cow::Owned(position.as_str().to_owned()),
        }
    }

    /// Groups whose settings apply to `position`, most specific first: its
    /// own group, then the broader groups that contain it.
    pub fn fallback_keys(self, position: &ChannelPosition) -> Vec<Cow<'static, str>> {
        let role = Cow::Borrowed(Role::of(position).key());
        match self {
            Grouping::Linked => vec![Cow::Borrowed(ALL)],
            Grouping::Roles => vec![role, Cow::Borrowed(ALL)],
            Grouping::Individual => vec![
                Cow::Owned(position.as_str().to_owned()),
                role,
                Cow::Borrowed(ALL),
            ],
        }
    }
}

/// The groups present in one layout and the group of each channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelGroups {
    /// Group keys in order of their first channel.
    pub keys: Vec<String>,
    /// Index into `keys` for each channel of the layout.
    pub channel_group: Vec<usize>,
}

impl ChannelGroups {
    pub fn new(grouping: Grouping, layout: &ChannelLayout) -> Self {
        let mut keys: Vec<String> = Vec::new();
        let channel_group = layout
            .positions()
            .iter()
            .map(|position| {
                let key = grouping.group_key(position);
                match keys.iter().position(|k| *k == key) {
                    Some(index) => index,
                    None => {
                        keys.push(key.into_owned());
                        keys.len() - 1
                    }
                }
            })
            .collect();
        ChannelGroups {
            keys,
            channel_group,
        }
    }

    /// Channels of the layout belonging to group `index`.
    pub fn channels(&self, index: usize) -> impl Iterator<Item = usize> + '_ {
        self.channel_group
            .iter()
            .enumerate()
            .filter(move |&(_, &g)| g == index)
            .map(|(c, _)| c)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn surround71() -> ChannelLayout {
        ChannelLayout::parse("FL,FR,FC,LFE,RL,RR,SL,SR")
    }

    #[test]
    fn linked_is_one_group() {
        let g = ChannelGroups::new(Grouping::Linked, &surround71());
        assert_eq!(g.keys, ["all"]);
        assert_eq!(g.channel_group, [0; 8]);
    }

    #[test]
    fn roles_split_a_71_layout() {
        let g = ChannelGroups::new(Grouping::Roles, &surround71());
        assert_eq!(g.keys, ["front", "center", "lfe", "rear", "surround"]);
        assert_eq!(g.channel_group, [0, 0, 1, 2, 3, 3, 4, 4]);
        assert_eq!(g.channels(3).collect::<Vec<_>>(), [4, 5]);
    }

    #[test]
    fn individual_uses_position_names() {
        let g = ChannelGroups::new(Grouping::Individual, &ChannelLayout::parse("AUX0,AUX1"));
        assert_eq!(g.keys, ["AUX0", "AUX1"]);
        let roles = ChannelGroups::new(Grouping::Roles, &ChannelLayout::parse("AUX0,AUX1"));
        assert_eq!(roles.keys, ["other"]);
    }

    #[test]
    fn fallbacks_go_from_specific_to_broad() {
        let fl = ChannelPosition::FrontLeft;
        assert_eq!(
            Grouping::Individual.fallback_keys(&fl),
            ["FL", "front", "all"]
        );
        assert_eq!(Grouping::Roles.fallback_keys(&fl), ["front", "all"]);
        assert_eq!(Grouping::Linked.fallback_keys(&fl), ["all"]);
    }
}
