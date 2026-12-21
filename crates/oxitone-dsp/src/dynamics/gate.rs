//! The noise gate: a two-threshold state machine with hold, on the core's
//! detector, ballistics and gain stages (D87).
//!
//! A [`Curve`](super::Curve) maps a level to a gain and remembers nothing.
//! A gate must: it opens at one level and closes at a lower one
//! (hysteresis), and it stays open for a while after the level has gone
//! (hold). Both need state, so the decision lives here and everything
//! around it is shared: the linked magnitude with its sidechain high-pass,
//! the smoothing of the gain in dB, the fast exponential and the gain
//! multiplication.
//!
//! The detector is the instantaneous magnitude, not an envelope. Hold is
//! what carries it across the zero crossings of a wave: every sample at or
//! above the close level re-arms it, so the gate closes only when a whole
//! hold time has passed without one. A hold of at least half the period of
//! the lowest frequency the detector sees therefore cannot chatter (the
//! plugin's lowest hold is 5 ms, and the sidechain high-pass starts at
//! 20 Hz).
//!
//! Channels are addressed by their index in the buffers given to
//! [`Gate::process`], so a processor with several groups hands every gate
//! the whole table and each one touches its own channels.

use super::detector::{self, HighPass, HighPassState};
use super::fastmath::{db_to_gain, power_to_db};
use super::{AttackOn, BLOCK, Ballistics, multiply, to_linear};

/// A gain closer than this to where it is going lands on it, so a settled
/// gate runs at exactly unity or exactly its range, and the exponential
/// tail never reaches the denormals.
const SNAP_DB: f32 = 1e-4;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GateParams {
    /// A disabled gate lets the signal through. It does so with the
    /// attack's ramp if it was closed, and then does no work at all.
    pub enabled: bool,
    /// Peak level at which a closed gate opens, in dBFS.
    pub open_db: f32,
    /// Peak level at or above which an open gate stays open; held to at
    /// most `open_db`.
    pub close_db: f32,
    pub attack_s: f32,
    /// Time the gate stays open after the last sample at or above
    /// `close_db`.
    pub hold_s: f32,
    pub release_s: f32,
    /// Attenuation of a closed gate in dB, zero or more.
    pub range_db: f32,
    /// Corner of the sidechain high-pass.
    pub sidechain_hz: f32,
}

impl GateParams {
    /// A gate that never attenuates.
    pub const OPEN: GateParams = GateParams {
        enabled: false,
        open_db: -40.0,
        close_db: -46.0,
        attack_s: 0.002,
        hold_s: 0.1,
        release_s: 0.15,
        range_db: 40.0,
        sidechain_hz: 80.0,
    };
}

/// The gate of one linked group of channels.
pub struct Gate {
    sample_rate: f32,
    /// Channels that receive the gain.
    members: Box<[usize]>,
    /// Channels the detector listens to.
    detecting: Box<[usize]>,
    params: GateParams,
    open_level: f32,
    close_level: f32,
    hold_frames: u32,
    highpass: HighPass,
    /// One per channel of the buffers, indexed like them.
    highpass_state: Box<[HighPassState]>,
    ballistics: Ballistics,
    // State kept across parameter changes.
    open: bool,
    hold_left: u32,
    /// Where the gain is going: 0 dB open, minus the range closed.
    target_db: f32,
    /// How far the gain is from `target_db`. The smoothing runs on this,
    /// not on the gain itself: in `f32` a gain near −40 dB stops moving
    /// about 0.005 dB short of it at a 50 ms release (and 0.2 dB at 2 s),
    /// because each step is under half a unit of the last place. Measured
    /// from the target the step shrinks with the distance and reaches it.
    distance_db: f32,
    /// Nothing ran since the gate went idle, so the sidechain holds stale
    /// samples.
    idle: bool,
    /// Largest detector magnitude of the last `process` call.
    peak: f32,
    magnitude: [f32; BLOCK],
    gain: [f32; BLOCK],
}

impl Gate {
    /// A gate for the channels `members` of a `channels`-channel table;
    /// `detect` lists those of them the detector listens to (a group with
    /// none detects on all of its members).
    pub fn new(
        sample_rate: f32,
        channels: usize,
        members: &[usize],
        detect: &[usize],
        params: GateParams,
    ) -> Self {
        let detecting = if detect.is_empty() { members } else { detect };
        let mut gate = Gate {
            sample_rate,
            members: members.into(),
            detecting: detecting.into(),
            params,
            open_level: 0.0,
            close_level: 0.0,
            hold_frames: 0,
            highpass: HighPass::design(params.sidechain_hz, sample_rate),
            highpass_state: vec![HighPassState::default(); channels].into_boxed_slice(),
            ballistics: Ballistics::new(0.0, 0.0, sample_rate, AttackOn::RisingGain),
            open: true,
            hold_left: 0,
            target_db: 0.0,
            distance_db: 0.0,
            idle: true,
            peak: 0.0,
            magnitude: [0.0; BLOCK],
            gain: [0.0; BLOCK],
        };
        gate.set_params(params);
        gate.hold_left = gate.hold_frames;
        gate
    }

    /// Takes new settings. Allocates nothing and keeps the state, so a
    /// threshold, time or range moved while the gate works takes effect
    /// from the next sample, without a reset.
    pub fn set_params(&mut self, params: GateParams) {
        if params.sidechain_hz != self.params.sidechain_hz {
            self.highpass = HighPass::design(params.sidechain_hz, self.sample_rate);
        }
        self.open_level = db_to_gain(params.open_db);
        self.close_level = db_to_gain(params.close_db.min(params.open_db));
        self.hold_frames = (params.hold_s * self.sample_rate).round().max(0.0) as u32;
        self.hold_left = self.hold_left.min(self.hold_frames);
        self.ballistics = Ballistics::new(
            params.attack_s,
            params.release_s,
            self.sample_rate,
            AttackOn::RisingGain,
        );
        self.params = params;
    }

    pub fn params(&self) -> &GateParams {
        &self.params
    }

    pub fn members(&self) -> &[usize] {
        &self.members
    }

    /// Carries on from the gates this one replaces, so a settings change
    /// that rebuilds the gates does not disturb the sound: the sidechain
    /// history of every channel it detects on, and the decision state of
    /// the gate that had its first channel (the gain does not step even if
    /// the channels were grouped differently).
    pub fn inherit(&mut self, previous: &[Gate]) {
        for &c in &self.detecting {
            if let Some(old) = previous.iter().find(|g| g.detecting.contains(&c)) {
                self.highpass_state[c] = old.highpass_state[c];
            }
        }
        let Some(first) = self.members.first() else {
            return;
        };
        if let Some(old) = previous.iter().find(|g| g.members.contains(first)) {
            self.open = old.open;
            self.hold_left = old.hold_left.min(self.hold_frames);
            self.idle = old.idle;
            self.target_db = self.target_for(self.open);
            self.distance_db = old.gain_db() - self.target_db;
        }
    }

    /// Gain applied at the end of the last call, in dB (zero or below).
    pub fn gain_db(&self) -> f32 {
        self.target_db + self.distance_db
    }

    fn target_for(&self, open: bool) -> f32 {
        if open {
            0.0
        } else {
            -self.params.range_db.max(0.0)
        }
    }

    /// Largest level the detector saw in the last call, in dBFS.
    pub fn level_db(&self) -> f32 {
        power_to_db(self.peak * self.peak)
    }

    /// Whether the gate has nothing to do: it lets everything through and
    /// has been told to.
    pub fn is_idle(&self) -> bool {
        !self.params.enabled && self.gain_db() == 0.0
    }

    /// Gates the group's channels in place. Never allocates or blocks.
    pub fn process(&mut self, buffers: &mut [&mut [f32]]) {
        debug_assert_eq!(buffers.len(), self.highpass_state.len());
        self.peak = 0.0;
        if buffers.len() != self.highpass_state.len() {
            return;
        }
        if self.is_idle() {
            self.idle = true;
            return;
        }
        if self.idle && self.params.enabled {
            // Waking: the sidechain starts from silence, and the gate from
            // open, so the first word is not cut.
            self.highpass_state.fill(HighPassState::default());
            self.open = true;
            self.hold_left = self.hold_frames;
            self.idle = false;
        }
        let frames = buffers.first().map_or(0, |b| b.len());
        let mut start = 0;
        while start < frames {
            let n = BLOCK.min(frames - start);
            self.block(buffers, start, n);
            start += n;
        }
    }

    /// Frames `start..start + n`.
    fn block(&mut self, buffers: &mut [&mut [f32]], start: usize, n: usize) {
        let enabled = self.params.enabled;
        if enabled {
            detector::linked_magnitude(
                buffers,
                &self.detecting,
                start,
                Some(&self.highpass),
                &mut self.highpass_state,
                &mut self.magnitude[..n],
            );
            self.peak = self.magnitude[..n].iter().fold(self.peak, |p, &m| p.max(m));
        }
        let closed_db = self.target_for(false);
        let mut unity = true;
        let (mut target, mut distance) = (self.target_db, self.distance_db);
        for (i, out) in self.gain[..n].iter_mut().enumerate() {
            if enabled {
                let level = self.magnitude[i];
                if level >= self.open_level || (self.open && level >= self.close_level) {
                    self.open = true;
                    self.hold_left = self.hold_frames;
                } else if self.open {
                    if self.hold_left == 0 {
                        self.open = false;
                    } else {
                        self.hold_left -= 1;
                    }
                }
            } else {
                // Leaving: open, with the hold armed for the next wake.
                self.open = true;
                self.hold_left = self.hold_frames;
            }
            let goal = if self.open { 0.0 } else { closed_db };
            // A new goal moves the distance by the same amount the goal
            // moved, so the gain itself does not step.
            distance += target - goal;
            target = goal;
            // The ballistics see the distance as a gain and 0 as the goal:
            // the direction, and so attack or release, comes out the same.
            distance = self.ballistics.step(distance, 0.0);
            if distance.abs() < SNAP_DB {
                distance = 0.0;
            }
            let gain_db = target + distance;
            unity &= gain_db == 0.0;
            *out = gain_db;
        }
        self.target_db = target;
        self.distance_db = distance;
        if unity {
            return;
        }
        to_linear(&mut self.gain[..n]);
        for &c in &self.members {
            multiply(&mut buffers[c][start..start + n], &self.gain[..n]);
        }
    }
}
