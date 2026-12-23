//! The user's settings (D132) and the delay that follows from them.

use serde::{Deserialize, Serialize};

use crate::{Model, SAMPLE_RATE, TRAINED_WINDOW};

/// Windows on offer, in frames at 44.1 kHz: 2, 3, 5 and 7.8 s. The self-test
/// has a stored result for each, and a new window means tuning the GPU again.
pub const WINDOWS: [usize; 4] = [88_200, 132_300, 220_500, TRAINED_WINDOW];

/// A window's length in seconds, as it is shown and kept in profiles.
pub fn window_s(window: usize) -> f64 {
    (window as f64 / f64::from(SAMPLE_RATE) * 10.0).round() / 10.0
}

/// Share of a hop that a pass may take.
pub const PASS_SHARE: f64 = 0.7;

/// How far apart the first and last of the shifted passes are.
pub const SHIFT_RANGE: usize = SAMPLE_RATE as usize / 2;

const SHORTEST_HOP_S: f64 = 0.05;
const LONGEST_HOP_S: f64 = 3.0;
/// Longest hop of all pairs together. More would not fit into the input ring.
const LONGEST_SHARED_HOP_S: f64 = 4.2;

/// How long the output takes to fade between the original and the result.
pub(crate) const LATE_FADE_S: f64 = 0.01;

/// Smallest resampler block at 44.1 kHz. Shorter ones cut into the treble.
const MIN_UNIT: usize = 588;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EngineKind {
    Cuda,
    Vulkan,
    Cpu,
}

/// What an engine is loaded for. Any other needs loading anew.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EngineSpec {
    pub kind: EngineKind,
    pub model: Model,
    /// In frames at 44.1 kHz.
    pub window: usize,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Settings {
    pub engine: EngineKind,
    pub model: Model,
    /// One of [`WINDOWS`].
    pub window: usize,
    /// For one pair of channels. Every further pair lengthens it by as much,
    /// because it takes another pass.
    pub hop_s: f64,
    pub lookahead_s: f64,
    /// At most the lookahead, because the fade happens inside it.
    pub crossfade_s: f64,
    /// Passes per hop, each over shifted audio, whose average is used.
    pub shifts: usize,
}

impl Settings {
    /// The values of D129, and of D178 for CUDA.
    pub fn new(engine: EngineKind, model: Model) -> Self {
        Self {
            engine,
            model,
            window: match engine {
                EngineKind::Cuda => 343_980,
                EngineKind::Vulkan | EngineKind::Cpu => 220_500,
            },
            hop_s: match engine {
                EngineKind::Cuda => 0.4,
                EngineKind::Vulkan => 0.5,
                EngineKind::Cpu => 1.05,
            },
            lookahead_s: 0.1,
            crossfade_s: 0.05,
            shifts: 1,
        }
    }

    pub fn spec(&self) -> EngineSpec {
        EngineSpec {
            kind: self.engine,
            model: self.model,
            window: self.window,
        }
    }
}

/// What the audio thread is called with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StreamFormat {
    pub rate: u32,
    /// Largest block. Longer ones work, but take from the worker's time.
    pub max_block: usize,
    /// Pairs of channels that are separated.
    pub pairs: usize,
}

#[derive(Clone, Debug, PartialEq, thiserror::Error)]
pub enum SettingsError {
    #[error("no resampling between {0} Hz and 44.1 kHz")]
    Rate(u32),
    #[error("the window has to be 2, 3, 5 or 7.8 s")]
    Window,
    #[error("the hop has to be between 0.05 and 3 s")]
    Hop,
    #[error("the lookahead has to be between 0 and 1 s")]
    Lookahead,
    #[error("the crossfade has to be between 0 and the lookahead")]
    Crossfade,
    #[error("shifts have to be between 1 and 4")]
    Shifts,
    #[error("hop and lookahead do not fit into the window")]
    TooLong,
}

/// Settings turned into frames. Hop and lookahead are rounded to whole
/// resampler blocks, which are 13.3 ms at the usual rates, so that every length
/// is exact at both rates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timing {
    pub rate: u32,
    /// One resampler block at the stream's rate, and at 44.1 kHz.
    pub(crate) unit: usize,
    pub(crate) unit_44k: usize,
    pub(crate) hop_units: usize,
    pub(crate) lookahead_units: usize,
    pub(crate) window: usize,
    pub(crate) crossfade: usize,
    pub(crate) shifts: usize,
    pub(crate) pairs: usize,
    /// Two for each of the model's stems.
    pub(crate) stem_channels: usize,
    /// Both resamplers together, at the stream's rate.
    pub(crate) resampling: usize,
    pub(crate) late_fade: usize,
    delay: usize,
}

impl Timing {
    pub fn new(format: StreamFormat, settings: &Settings) -> Result<Self, SettingsError> {
        let rate = format.rate as usize;
        let common = gcd(rate, SAMPLE_RATE as usize);
        let (up, down) = (rate / common, SAMPLE_RATE as usize / common);
        // Even blocks, because a resampler's delay is half of one.
        let blocks = MIN_UNIT.div_ceil(down).next_multiple_of(2);
        let (unit, unit_44k) = (up * blocks, down * blocks);
        if unit_44k > SAMPLE_RATE as usize / 10 {
            return Err(SettingsError::Rate(format.rate));
        }
        if !WINDOWS.contains(&settings.window) {
            return Err(SettingsError::Window);
        }
        if !(SHORTEST_HOP_S..=LONGEST_HOP_S).contains(&settings.hop_s) {
            return Err(SettingsError::Hop);
        }
        if !(0.0..=1.0).contains(&settings.lookahead_s) {
            return Err(SettingsError::Lookahead);
        }
        if !(0.0..=settings.lookahead_s).contains(&settings.crossfade_s) {
            return Err(SettingsError::Crossfade);
        }
        if !(1..=4).contains(&settings.shifts) {
            return Err(SettingsError::Shifts);
        }
        let unit_s = unit as f64 / rate as f64;
        // A lookahead is never shorter than asked, a hop is the nearest one.
        let units = |seconds: f64| seconds / unit_s;
        let pairs = format.pairs.max(1);
        let mut hop_units = (units(settings.hop_s * pairs as f64).round() as usize).max(1);
        let lookahead_units = (units(settings.lookahead_s) - 1e-6).ceil() as usize;
        if pairs > 1 {
            let shifted = if settings.shifts > 1 { SHIFT_RANGE } else { 0 };
            let run = ((settings.window - shifted) / unit_44k).saturating_sub(lookahead_units);
            hop_units = hop_units.min(run).min(units(LONGEST_SHARED_HOP_S) as usize);
        }
        let resampling = if unit == unit_44k { 0 } else { unit };
        let late_fade = (LATE_FADE_S * rate as f64) as usize;
        let hop = hop_units * unit;
        // The hop has to be heard first, then come the lookahead and the pass.
        // The fade to the original needs audio to fade out with, and the worker
        // is only woken and only needed at the borders of blocks.
        let delay = hop
            + lookahead_units * unit
            + (hop as f64 * PASS_SHARE).ceil() as usize
            + resampling
            + late_fade
            + format.max_block;
        let timing = Self {
            rate: format.rate,
            unit,
            unit_44k,
            hop_units,
            lookahead_units,
            window: settings.window,
            crossfade: (settings.crossfade_s * f64::from(SAMPLE_RATE)) as usize,
            shifts: settings.shifts,
            pairs,
            stem_channels: 2 * settings.model.stems().len(),
            resampling,
            late_fade,
            delay,
        };
        match timing.longest_run() >= hop_units {
            true => Ok(timing),
            false => Err(SettingsError::TooLong),
        }
    }

    /// The delay between input and output, in frames of the stream.
    pub fn delay(&self) -> usize {
        self.delay
    }

    pub fn delay_s(&self) -> f64 {
        self.delay as f64 / f64::from(self.rate)
    }

    /// The hop after rounding, in frames of the stream.
    pub fn hop(&self) -> usize {
        self.hop_units * self.unit
    }

    pub fn hop_s(&self) -> f64 {
        self.hop() as f64 / f64::from(self.rate)
    }

    /// The next setting of the hop that gives these pairs no less than
    /// `seconds` together.
    pub(crate) fn hop_from(&self, seconds: f64) -> f64 {
        let unit_s = self.unit as f64 / f64::from(self.rate);
        let pairs = self.pairs as f64;
        let (shortest, longest) = (SHORTEST_HOP_S * pairs, LONGEST_HOP_S * pairs - unit_s);
        let units = (seconds.clamp(shortest, longest) / unit_s).ceil();
        units.min(self.longest_run() as f64) * unit_s / pairs
    }

    /// The most units one pass can deliver.
    pub(crate) fn longest_run(&self) -> usize {
        let shifted = if self.shifts > 1 { SHIFT_RANGE } else { 0 };
        (self.window - shifted) / self.unit_44k - self.lookahead_units
    }
}

fn gcd(a: usize, b: usize) -> usize {
    if b == 0 { a } else { gcd(b, a % b) }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FORMAT: StreamFormat = StreamFormat {
        rate: 48_000,
        max_block: 1024,
        pairs: 1,
    };

    #[test]
    fn lengths_are_exact_at_both_rates() {
        for rate in [32_000, 44_100, 48_000, 88_200, 96_000, 176_400, 192_000] {
            let format = StreamFormat { rate, ..FORMAT };
            let timing =
                Timing::new(format, &Settings::new(EngineKind::Cuda, Model::SixStems)).unwrap();
            assert_eq!(timing.unit * 44_100, timing.unit_44k * rate as usize);
            assert_eq!((timing.unit % 2, timing.unit_44k % 2), (0, 0));
            assert!((timing.hop_s() - 0.4).abs() < 0.015, "{rate}");
        }
        assert_eq!(
            Timing::new(
                StreamFormat {
                    rate: 48_001,
                    ..FORMAT
                },
                &Settings::new(EngineKind::Cuda, Model::SixStems)
            ),
            Err(SettingsError::Rate(48_001))
        );
    }

    #[test]
    fn the_delay_is_the_sum_of_its_parts() {
        let timing =
            Timing::new(FORMAT, &Settings::new(EngineKind::Vulkan, Model::SixStems)).unwrap();
        // 38 and 8 blocks of 640 frames.
        assert_eq!(timing.hop(), 24_320);
        assert_eq!(timing.delay(), 24_320 + 5_120 + 17_024 + 640 + 480 + 1024);
    }

    #[test]
    fn every_pair_lengthens_the_hop() {
        let settings = Settings::new(EngineKind::Cuda, Model::SixStems);
        let hop = |pairs| {
            Timing::new(StreamFormat { pairs, ..FORMAT }, &settings)
                .unwrap()
                .hop_s()
        };
        assert!((hop(3) - 1.2).abs() < 0.015);
        let settings = Settings::new(EngineKind::Cpu, Model::SixStems);
        let surround = StreamFormat { pairs: 5, ..FORMAT };
        let timing = Timing::new(surround, &settings).unwrap();
        assert!(timing.hop_s() <= LONGEST_SHARED_HOP_S);
        let hop_s = Timing::new(StreamFormat { pairs: 3, ..FORMAT }, &settings)
            .unwrap()
            .hop_from(1.5);
        assert!((0.5..0.51).contains(&hop_s), "{hop_s}");
    }

    #[test]
    fn a_calibrated_hop_is_rounded_up_and_accepted() {
        let settings = Settings::new(EngineKind::Vulkan, Model::SixStems);
        let timing = Timing::new(FORMAT, &settings).unwrap();
        for seconds in [0.0, 0.21, 0.5, 2.9, 100.0] {
            let hop_s = timing.hop_from(seconds);
            let hop = Timing::new(FORMAT, &Settings { hop_s, ..settings }).unwrap();
            assert!((hop.hop_s() - hop_s).abs() < 1e-9, "{seconds}");
            let short = Settings {
                window: WINDOWS[0],
                hop_s: 0.5,
                ..settings
            };
            let short = Timing::new(FORMAT, &short).unwrap().hop_from(seconds);
            let settings = Settings {
                window: WINDOWS[0],
                hop_s: short,
                ..settings
            };
            assert!(Timing::new(FORMAT, &settings).is_ok(), "{seconds}");
            assert!(hop_s >= seconds.min(2.9) && hop_s < seconds.max(0.05) + 0.0134);
        }
    }

    #[test]
    fn impossible_settings_are_refused() {
        let good = Settings::new(EngineKind::Cuda, Model::SixStems);
        let error = |settings| Timing::new(FORMAT, &settings).unwrap_err();
        assert_eq!(
            error(Settings {
                window: 1000,
                ..good
            }),
            SettingsError::Window
        );
        assert_eq!(
            error(Settings {
                hop_s: f64::NAN,
                ..good
            }),
            SettingsError::Hop
        );
        assert_eq!(
            error(Settings {
                lookahead_s: 2.0,
                ..good
            }),
            SettingsError::Lookahead
        );
        assert_eq!(
            error(Settings {
                crossfade_s: 0.2,
                ..good
            }),
            SettingsError::Crossfade
        );
        assert_eq!(error(Settings { shifts: 0, ..good }), SettingsError::Shifts);
        let long = Settings {
            window: 88_200,
            hop_s: 1.5,
            lookahead_s: 1.0,
            ..good
        };
        assert_eq!(error(long), SettingsError::TooLong);
    }
}
