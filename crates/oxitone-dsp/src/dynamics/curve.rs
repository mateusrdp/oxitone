//! The static gain curve of a dynamics processor: input level in dB to the
//! gain to apply in dB, with a soft knee (the quadratic knee of Giannoulis,
//! Massberg and Reiss, "Digital Dynamic Range Compressor Design", 2012).

/// Which side of the threshold the curve acts on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CurveKind {
    /// Reduces gain above the threshold (compressor, limiter).
    Compress,
    /// Reduces gain below the threshold (gate, downward expander).
    Expand,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Curve {
    pub kind: CurveKind,
    pub threshold_db: f32,
    /// Slope change beyond the threshold, 1 or more. `f32::INFINITY` is a
    /// hard limit (compress) or a mute (expand).
    pub ratio: f32,
    /// Width of the soft knee, centred on the threshold; 0 for a hard knee.
    pub knee_db: f32,
    /// Most the curve may attenuate, in dB (positive). A gate's range.
    pub range_db: f32,
}

impl Curve {
    /// A transparent curve: no change at any level.
    pub const UNITY: Curve = Curve {
        kind: CurveKind::Compress,
        threshold_db: 0.0,
        ratio: 1.0,
        knee_db: 0.0,
        range_db: 120.0,
    };

    /// Gain change in dB for an input level of `level_db`: zero or negative.
    #[inline(always)]
    pub fn gain_db(&self, level_db: f32) -> f32 {
        let over = level_db - self.threshold_db;
        let half = 0.5 * self.knee_db;
        // How far into the acting region the level is, and by how much the
        // output slope departs from 1 there. An infinite ratio is limited
        // so that `k * 0` stays 0.
        let (depth, k) = match self.kind {
            CurveKind::Compress => (over, self.ratio.recip() - 1.0),
            CurveKind::Expand => (-over, (1.0 - self.ratio).max(-1.0e6)),
        };
        let reduction = if depth > half {
            k * depth
        } else if depth > -half {
            // Inside the knee the curve is quadratic and joins both straight
            // parts with equal slope.
            let d = depth + half;
            k * d * d / (2.0 * self.knee_db)
        } else {
            0.0
        };
        reduction.max(-self.range_db)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compressor(knee_db: f32) -> Curve {
        Curve {
            kind: CurveKind::Compress,
            threshold_db: -20.0,
            ratio: 4.0,
            knee_db,
            ..Curve::UNITY
        }
    }

    #[test]
    fn hard_knee_compressor_follows_the_ratio() {
        let c = compressor(0.0);
        assert_eq!(c.gain_db(-30.0), 0.0);
        assert_eq!(c.gain_db(-20.0), 0.0);
        // 20 dB over a 4:1 threshold leaves 5 dB over: −15 dB of gain.
        assert!((c.gain_db(0.0) + 15.0).abs() < 1e-5);
        assert!((c.gain_db(-10.0) + 7.5).abs() < 1e-5);
    }

    #[test]
    fn soft_knee_matches_the_published_curve() {
        let c = compressor(10.0);
        // The output level at the knee's edges and centre, from
        // y = x + (1/R − 1)(x − T + W/2)² / 2W inside the knee.
        let out = |x: f32| x + c.gain_db(x);
        assert!((out(-25.0) + 25.0).abs() < 1e-5, "lower edge is untouched");
        let centre = -20.0 + (0.25 - 1.0) * 25.0 / 20.0;
        assert!((out(-20.0) - centre).abs() < 1e-5);
        // The upper edge joins the straight line.
        assert!((out(-15.0) - (-20.0 + 5.0 / 4.0)).abs() < 1e-5);
        // Continuous, and with no kink at either edge.
        let step = 1e-3;
        for edge in [-25.0f32, -15.0] {
            let slope = |a: f32| (out(a + step) - out(a)) / step;
            assert!((slope(edge - 2.0 * step) - slope(edge + step)).abs() < 5e-3);
        }
    }

    #[test]
    fn gain_never_rises_and_falls_with_level() {
        let c = compressor(6.0);
        let mut previous = f32::MAX;
        for i in 0..=1200 {
            let g = c.gain_db(-120.0 + i as f32 * 0.1);
            assert!(g <= 0.0 && g <= previous + 1e-6);
            previous = g;
        }
    }

    #[test]
    fn an_infinite_ratio_holds_the_threshold() {
        let c = Curve {
            ratio: f32::INFINITY,
            threshold_db: -1.0,
            ..Curve::UNITY
        };
        assert!((c.gain_db(5.0) + 6.0).abs() < 1e-5);
        assert_eq!(c.gain_db(-3.0), 0.0);
    }

    #[test]
    fn expander_attenuates_below_the_threshold_down_to_the_range() {
        let gate = Curve {
            kind: CurveKind::Expand,
            threshold_db: -40.0,
            ratio: 4.0,
            knee_db: 0.0,
            range_db: 24.0,
        };
        assert_eq!(gate.gain_db(-30.0), 0.0);
        assert_eq!(gate.gain_db(-40.0), 0.0);
        // 4 dB under a 4:1 expander: 12 dB of attenuation.
        assert!((gate.gain_db(-44.0) + 12.0).abs() < 1e-5);
        assert_eq!(gate.gain_db(-100.0), -24.0, "limited by the range");
        let soft = Curve {
            knee_db: 8.0,
            ..gate
        };
        // At the threshold the knee gives (1 − R) · (W/2)² / 2W = −3 dB.
        assert!((soft.gain_db(-40.0) + 3.0).abs() < 1e-5);
        assert_eq!(soft.gain_db(-35.9), 0.0, "above the knee");
    }
}
