//! Channel layouts as reported by PipeWire.

use std::fmt;
use std::str::FromStr;

/// One channel position. Known SPA positions are named; anything else
/// (including `AUXn` on pro-audio interfaces) is kept verbatim so layouts
/// round-trip unchanged.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ChannelPosition {
    Mono,
    FrontLeft,
    FrontRight,
    FrontCenter,
    Lfe,
    SideLeft,
    SideRight,
    RearLeft,
    RearRight,
    RearCenter,
    Other(String),
}

impl ChannelPosition {
    /// The SPA short name, as used in `audio.position` and `audio.channel`.
    pub fn as_str(&self) -> &str {
        match self {
            ChannelPosition::Mono => "MONO",
            ChannelPosition::FrontLeft => "FL",
            ChannelPosition::FrontRight => "FR",
            ChannelPosition::FrontCenter => "FC",
            ChannelPosition::Lfe => "LFE",
            ChannelPosition::SideLeft => "SL",
            ChannelPosition::SideRight => "SR",
            ChannelPosition::RearLeft => "RL",
            ChannelPosition::RearRight => "RR",
            ChannelPosition::RearCenter => "RC",
            ChannelPosition::Other(name) => name,
        }
    }
}

impl FromStr for ChannelPosition {
    type Err = std::convert::Infallible;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ok(match s {
            "MONO" => ChannelPosition::Mono,
            "FL" => ChannelPosition::FrontLeft,
            "FR" => ChannelPosition::FrontRight,
            "FC" => ChannelPosition::FrontCenter,
            "LFE" => ChannelPosition::Lfe,
            "SL" => ChannelPosition::SideLeft,
            "SR" => ChannelPosition::SideRight,
            "RL" => ChannelPosition::RearLeft,
            "RR" => ChannelPosition::RearRight,
            "RC" => ChannelPosition::RearCenter,
            other => ChannelPosition::Other(other.to_owned()),
        })
    }
}

impl fmt::Display for ChannelPosition {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Ordered channel positions of a device or node.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct ChannelLayout {
    positions: Vec<ChannelPosition>,
}

impl ChannelLayout {
    pub fn new(positions: Vec<ChannelPosition>) -> Self {
        ChannelLayout { positions }
    }

    /// Parses a PipeWire position list such as `"FL,FR"` or `"[ FL FR ]"`.
    pub fn parse(list: &str) -> Self {
        let positions = list
            .split(|c: char| c == ',' || c.is_whitespace() || c == '[' || c == ']')
            .filter(|s| !s.is_empty())
            .map(|s| s.parse().expect("infallible"))
            .collect();
        ChannelLayout { positions }
    }

    pub fn channels(&self) -> usize {
        self.positions.len()
    }

    pub fn positions(&self) -> &[ChannelPosition] {
        &self.positions
    }

    pub fn is_empty(&self) -> bool {
        self.positions.is_empty()
    }

    /// Comma-separated form for the `audio.position` property.
    pub fn to_property(&self) -> String {
        let names: Vec<&str> = self.positions.iter().map(ChannelPosition::as_str).collect();
        names.join(",")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_both_property_forms() {
        let a = ChannelLayout::parse("FL,FR,FC,LFE,RL,RR,SL,SR");
        let b = ChannelLayout::parse("[ FL FR FC LFE RL RR SL SR ]");
        assert_eq!(a, b);
        assert_eq!(a.channels(), 8);
        assert_eq!(a.positions()[3], ChannelPosition::Lfe);
        assert_eq!(a.to_property(), "FL,FR,FC,LFE,RL,RR,SL,SR");
    }

    #[test]
    fn unknown_positions_round_trip() {
        let l = ChannelLayout::parse("AUX0,AUX1,AUX31");
        assert_eq!(l.positions()[2], ChannelPosition::Other("AUX31".into()));
        assert_eq!(l.to_property(), "AUX0,AUX1,AUX31");
    }
}
