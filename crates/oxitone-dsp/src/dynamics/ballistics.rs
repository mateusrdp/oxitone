//! Attack and release of the gain change, as one-pole smoothing in dB.

/// Which direction of gain change the attack time governs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttackOn {
    /// Gain falling: a compressor or limiter taking hold.
    FallingGain,
    /// Gain rising: a gate or expander opening.
    RisingGain,
}

/// Smoothing coefficient for a time constant: the step response reaches
/// 1 − 1/e (63.2 %) after `seconds`. Zero seconds is no smoothing.
pub fn coefficient(seconds: f32, sample_rate: f32) -> f32 {
    if seconds <= 0.0 {
        0.0
    } else {
        (-1.0 / (seconds * sample_rate)).exp()
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ballistics {
    attack: f32,
    release: f32,
    attack_on: AttackOn,
}

impl Ballistics {
    pub fn new(attack_s: f32, release_s: f32, sample_rate: f32, attack_on: AttackOn) -> Self {
        Ballistics {
            attack: coefficient(attack_s, sample_rate),
            release: coefficient(release_s, sample_rate),
            attack_on,
        }
    }

    /// Moves the gain `state` one sample towards `target` (both in dB).
    #[inline(always)]
    pub fn step(&self, state: f32, target: f32) -> f32 {
        let falling = target < state;
        let attacking = match self.attack_on {
            AttackOn::FallingGain => falling,
            AttackOn::RisingGain => !falling,
        };
        let c = if attacking { self.attack } else { self.release };
        target + c * (state - target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Samples until `state` has covered 1 − 1/e of the way to `target`.
    fn time_constant(b: &Ballistics, from: f32, to: f32, rate: f32) -> f32 {
        let mut state = from;
        let goal = from + (to - from) * (1.0 - (-1.0f32).exp());
        let mut n = 0;
        while (state - goal).signum() == (from - goal).signum() {
            state = b.step(state, to);
            n += 1;
        }
        n as f32 / rate
    }

    #[test]
    fn attack_and_release_reach_63_percent_at_their_time_constants() {
        let rate = 48_000.0;
        let b = Ballistics::new(0.005, 0.120, rate, AttackOn::FallingGain);
        let attack = time_constant(&b, 0.0, -12.0, rate);
        let release = time_constant(&b, -12.0, 0.0, rate);
        assert!((attack / 0.005 - 1.0).abs() < 0.01, "attack {attack}");
        assert!((release / 0.120 - 1.0).abs() < 0.01, "release {release}");
    }

    #[test]
    fn a_gate_attacks_as_the_gain_rises() {
        let rate = 48_000.0;
        let b = Ballistics::new(0.001, 0.100, rate, AttackOn::RisingGain);
        assert!((time_constant(&b, -40.0, 0.0, rate) / 0.001 - 1.0).abs() < 0.05);
        assert!((time_constant(&b, 0.0, -40.0, rate) / 0.100 - 1.0).abs() < 0.01);
    }

    #[test]
    fn zero_time_follows_at_once() {
        let b = Ballistics::new(0.0, 0.0, 48_000.0, AttackOn::FallingGain);
        assert_eq!(b.step(0.0, -9.0), -9.0);
        assert_eq!(b.step(-9.0, 0.0), 0.0);
    }
}
