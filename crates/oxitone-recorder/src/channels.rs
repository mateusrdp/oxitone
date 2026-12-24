//! Which channels a file gets, and in what order.

use oxitone_core::{ChannelLayout, ChannelPosition};

/// How the samples of a frame are made from the pipeline's channels.
pub(crate) enum Mapping {
    /// Channel indices in the file's order.
    Reorder(Vec<usize>),
    /// Left and right gain of each channel.
    Downmix(Vec<[f32; 2]>),
}

impl Mapping {
    /// The order of WAV and FLAC, and the speaker mask that names the channels.
    /// The mask is 0 for layouts it cannot name, which keep their order.
    pub fn wave(layout: &ChannelLayout) -> (Self, u32) {
        match ranked(layout, speaker_bit) {
            Some(order) => {
                let bits = layout.positions().iter().filter_map(speaker_bit);
                (
                    Self::Reorder(order),
                    bits.fold(0, |mask, bit| mask | 1 << bit),
                )
            }
            None => (Self::unchanged(layout), 0),
        }
    }

    /// The order that the Vorbis specification gives up to eight channels.
    pub fn vorbis(layout: &ChannelLayout) -> Self {
        ranked(layout, vorbis_rank).map_or_else(|| Self::unchanged(layout), Self::Reorder)
    }

    /// At most two channels. Surround is mixed down without the LFE, scaled so
    /// that it cannot clip. Of a layout without speaker names, such as that of
    /// an audio interface, it is the first two.
    pub fn stereo(layout: &ChannelLayout) -> Self {
        let positions = layout.positions();
        if positions.len() <= 2 {
            return Self::unchanged(layout);
        }
        let is_named = [ChannelPosition::FrontLeft, ChannelPosition::FrontRight]
            .iter()
            .all(|front| positions.contains(front));
        if !is_named {
            return Self::Reorder(vec![0, 1]);
        }
        let mut gains: Vec<[f32; 2]> = positions.iter().map(downmix_gains).collect();
        let sum = |side: usize| gains.iter().map(|gain| gain[side]).sum::<f32>();
        let scale = 1.0 / sum(0).max(sum(1));
        for gain in gains.as_flattened_mut() {
            *gain *= scale;
        }
        Self::Downmix(gains)
    }

    pub fn channels(&self) -> usize {
        match self {
            Self::Reorder(order) => order.len(),
            Self::Downmix(_) => 2,
        }
    }

    /// Appends one frame. `sample` reads a channel of the pipeline.
    pub fn push_frame(&self, out: &mut Vec<f32>, sample: impl Fn(usize) -> f32) {
        match self {
            Self::Reorder(order) => out.extend(order.iter().map(|&channel| sample(channel))),
            Self::Downmix(gains) => {
                let mut mixed = [0.0; 2];
                for (channel, gain) in gains.iter().enumerate() {
                    let sample = sample(channel);
                    mixed[0] += gain[0] * sample;
                    mixed[1] += gain[1] * sample;
                }
                out.extend(mixed);
            }
        }
    }

    fn unchanged(layout: &ChannelLayout) -> Self {
        Self::Reorder((0..layout.channels()).collect())
    }
}

/// Channel indices sorted by rank, if every channel has one of its own.
fn ranked(
    layout: &ChannelLayout,
    rank: impl Fn(&ChannelPosition) -> Option<u32>,
) -> Option<Vec<usize>> {
    let ranks: Option<Vec<u32>> = layout.positions().iter().map(rank).collect();
    let ranks = ranks?;
    let mut order: Vec<usize> = (0..ranks.len()).collect();
    order.sort_by_key(|&channel| ranks[channel]);
    let is_distinct = order
        .windows(2)
        .all(|pair| ranks[pair[0]] != ranks[pair[1]]);
    is_distinct.then_some(order)
}

/// The bit of WAVE's speaker mask, whose order is also that of the channels.
fn speaker_bit(position: &ChannelPosition) -> Option<u32> {
    Some(match position {
        ChannelPosition::FrontLeft => 0,
        ChannelPosition::FrontRight => 1,
        ChannelPosition::Mono | ChannelPosition::FrontCenter => 2,
        ChannelPosition::Lfe => 3,
        ChannelPosition::RearLeft => 4,
        ChannelPosition::RearRight => 5,
        ChannelPosition::RearCenter => 8,
        ChannelPosition::SideLeft => 9,
        ChannelPosition::SideRight => 10,
        ChannelPosition::Other(_) => return None,
    })
}

fn vorbis_rank(position: &ChannelPosition) -> Option<u32> {
    Some(match position {
        ChannelPosition::FrontLeft => 0,
        ChannelPosition::Mono | ChannelPosition::FrontCenter => 1,
        ChannelPosition::FrontRight => 2,
        ChannelPosition::SideLeft => 3,
        ChannelPosition::SideRight => 4,
        ChannelPosition::RearLeft => 5,
        ChannelPosition::RearRight => 6,
        ChannelPosition::RearCenter => 7,
        ChannelPosition::Lfe => 8,
        ChannelPosition::Other(_) => return None,
    })
}

/// ITU-R BS.775: centre and surround at −3 dB.
fn downmix_gains(position: &ChannelPosition) -> [f32; 2] {
    const HALF_POWER: f32 = std::f32::consts::FRAC_1_SQRT_2;
    match position {
        ChannelPosition::FrontLeft => [1.0, 0.0],
        ChannelPosition::FrontRight => [0.0, 1.0],
        ChannelPosition::Mono | ChannelPosition::FrontCenter => [HALF_POWER; 2],
        ChannelPosition::SideLeft | ChannelPosition::RearLeft => [HALF_POWER, 0.0],
        ChannelPosition::SideRight | ChannelPosition::RearRight => [0.0, HALF_POWER],
        ChannelPosition::RearCenter => [0.5; 2],
        ChannelPosition::Lfe | ChannelPosition::Other(_) => [0.0; 2],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(layout: &str, mapping: &Mapping) -> String {
        let layout = ChannelLayout::parse(layout);
        let Mapping::Reorder(order) = mapping else {
            panic!("not a reordering");
        };
        let names: Vec<_> = order
            .iter()
            .map(|&c| layout.positions()[c].as_str())
            .collect();
        names.join(",")
    }

    fn wave(layout: &str) -> (String, u32) {
        let (mapping, mask) = Mapping::wave(&ChannelLayout::parse(layout));
        (names(layout, &mapping), mask)
    }

    #[test]
    fn wave_files_follow_the_speaker_mask() {
        assert_eq!(wave("MONO"), ("MONO".into(), 0x4));
        assert_eq!(wave("FL,FR"), ("FL,FR".into(), 0x3));
        let (order, mask) = wave("FL,FR,RL,RR,FC,LFE,SL,SR");
        assert_eq!((order.as_str(), mask), ("FL,FR,FC,LFE,RL,RR,SL,SR", 0x63f));
        assert_eq!(wave("AUX0,AUX1,AUX2"), ("AUX0,AUX1,AUX2".into(), 0));
    }

    #[test]
    fn vorbis_has_its_own_order() {
        let vorbis = |layout| names(layout, &Mapping::vorbis(&ChannelLayout::parse(layout)));
        assert_eq!(vorbis("FL,FR,FC,LFE,RL,RR"), "FL,FC,FR,RL,RR,LFE");
        assert_eq!(
            vorbis("FL,FR,FC,LFE,RL,RR,SL,SR"),
            "FL,FC,FR,SL,SR,RL,RR,LFE"
        );
        assert_eq!(vorbis("FL,FR,RL,RR"), "FL,FR,RL,RR");
    }

    #[test]
    fn a_downmix_cannot_clip_and_leaves_stereo_alone() {
        let stereo = |layout| Mapping::stereo(&ChannelLayout::parse(layout));
        assert_eq!(names("FL,FR", &stereo("FL,FR")), "FL,FR");
        assert_eq!(
            names("AUX0,AUX1,AUX2", &stereo("AUX0,AUX1,AUX2")),
            "AUX0,AUX1"
        );
        let mut out = Vec::new();
        stereo("FL,FR,FC,LFE,RL,RR").push_frame(&mut out, |_| 1.0);
        assert!(out.iter().all(|s| (s - 1.0).abs() < 1e-6), "{out:?}");
    }
}
