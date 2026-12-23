//! Parametric equalizer with an unlimited number of bands.

use crate::biquad::{BiquadSpec, Coefficients, FilterKind, db_to_linear};

#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ParametricBand {
    pub kind: FilterKind,
    pub freq: f64,
    pub gain_db: f64,
    pub q: f64,
    pub enabled: bool,
    pub solo: bool,
}

/// Largest boost or cut of a band and of the preamp, in dB.
pub const MAX_GAIN_DB: f64 = 24.0;
/// Range of a band's Q.
pub const MIN_Q: f64 = 0.1;
pub const MAX_Q: f64 = 40.0;
/// Range of a band's frequency, in Hz.
pub const MIN_FREQ: f64 = 10.0;
pub const MAX_FREQ: f64 = 22_000.0;

impl ParametricBand {
    /// The band held to the ranges above, which are those of the view.
    pub fn clamped(&self) -> Self {
        ParametricBand {
            freq: self.freq.clamp(MIN_FREQ, MAX_FREQ),
            gain_db: self.gain_db.clamp(-MAX_GAIN_DB, MAX_GAIN_DB),
            q: self.q.clamp(MIN_Q, MAX_Q),
            ..self.clone()
        }
    }

    pub fn new(kind: FilterKind, freq: f64, gain_db: f64, q: f64) -> Self {
        ParametricBand {
            kind,
            freq,
            gain_db,
            q,
            enabled: true,
            solo: false,
        }
    }

    pub fn spec(&self) -> BiquadSpec {
        BiquadSpec {
            kind: self.kind,
            freq: self.freq,
            gain_db: self.gain_db,
            q: self.q,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct ParametricSettings {
    pub bands: Vec<ParametricBand>,
    pub preamp_db: f64,
}

impl ParametricSettings {
    /// The settings held to their ranges, so that a file cannot ask for a
    /// gain that overflows.
    pub fn clamped(&self) -> Self {
        ParametricSettings {
            bands: self.bands.iter().map(ParametricBand::clamped).collect(),
            preamp_db: self.preamp_db.clamp(-MAX_GAIN_DB, MAX_GAIN_DB),
        }
    }

    /// Bands that contribute to the output: enabled bands, restricted to the
    /// soloed ones while any enabled band is soloed.
    pub fn audible_bands(&self) -> impl Iterator<Item = &ParametricBand> {
        let soloing = self.bands.iter().any(|b| b.enabled && b.solo);
        self.bands
            .iter()
            .filter(move |b| b.enabled && (!soloing || b.solo))
    }

    /// Active stages for the audio thread: identity stages (0 dB bells and
    /// shelves) are skipped and the preamp is folded into the first stage.
    pub fn coefficients(&self, sample_rate: f64) -> Vec<Coefficients> {
        let stages = self
            .audible_bands()
            .map(|b| Coefficients::design(&b.spec(), sample_rate))
            .filter(|c| !c.is_identity())
            .collect();
        crate::fold_gain(stages, db_to_linear(self.preamp_db))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::response::cascade_db;

    const FS: f64 = 48_000.0;

    #[test]
    fn solo_restricts_to_soloed_bands() {
        let mut s = ParametricSettings {
            bands: vec![
                ParametricBand::new(FilterKind::Bell, 100.0, 6.0, 1.0),
                ParametricBand::new(FilterKind::Bell, 5000.0, -6.0, 1.0),
            ],
            preamp_db: 0.0,
        };
        assert_eq!(s.coefficients(FS).len(), 2);
        s.bands[1].solo = true;
        let stages = s.coefficients(FS);
        assert_eq!(stages.len(), 1);
        assert!((cascade_db(&stages, 5000.0, FS) + 6.0).abs() < 1e-9);
        s.bands[1].enabled = false;
        assert_eq!(s.coefficients(FS).len(), 1);
    }

    #[test]
    fn zero_gain_bands_are_skipped() {
        let s = ParametricSettings {
            bands: vec![
                ParametricBand::new(FilterKind::Bell, 100.0, 0.0, 1.0),
                ParametricBand::new(FilterKind::HighPass, 30.0, 0.0, 0.7),
            ],
            preamp_db: 0.0,
        };
        assert_eq!(s.coefficients(FS).len(), 1);
    }

    #[test]
    fn preamp_alone_is_one_gain_stage() {
        let s = ParametricSettings {
            bands: vec![],
            preamp_db: 3.0,
        };
        let stages = s.coefficients(FS);
        assert_eq!(stages, vec![Coefficients::gain(db_to_linear(3.0))]);
    }
}
