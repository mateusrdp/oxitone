//! The dynamics core shared by the gate, limiter and compressor: detection
//! linked across a channel group, a gain computer, attack and release,
//! optional lookahead, and gain applied to every channel of the group.
//!
//! Per group and sample the work is one logarithm, the curve, one smoothing
//! step and one exponential, however many channels the group has. The
//! detection and the gain multiplication run over blocks of frames, which
//! vectorize across the contiguous planar buffers (D80).
//!
//! Settings are plain numbers: [`Dynamics::set_params`] allocates nothing and
//! keeps the envelope state, so a parameter change moves the curve and the
//! time constants without a crossfade, which would pump.
//!
//! The compressor is a [`Dynamics`] per channel group. Two other stages do not
//! fit it and are built from the same parts.
//! [`Gate`] replaces the gain computer with a state machine, because its
//! decision has memory (D87). [`Limiter`] smooths the gain over the
//! lookahead and clamps at its ceiling, so that no sample can pass it (D92).

pub mod ballistics;
pub mod curve;
pub mod delay;
pub mod detector;
pub mod fastmath;
pub mod gate;
pub mod limiter;
mod true_peak;
pub mod window;

use multiversion::multiversion;

pub use ballistics::{AttackOn, Ballistics, Envelope};
pub use curve::{Curve, CurveKind};
pub use delay::LookaheadDelay;
pub use detector::{DetectorMode, HighPass};
pub use gate::{Gate, GateParams};
pub use limiter::{Limiter, LimiterLevels, LimiterParams};
pub use window::{MovingAverage, SlidingMax};

use detector::HighPassState;
use fastmath::{db_to_gain, power_to_db};

/// Frames handled per block.
pub const BLOCK: usize = 128;

/// Shortest time constant of a change of make-up gain, in seconds.
const MIN_MAKEUP_SECONDS: f32 = 0.005;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DynamicsParams {
    pub detector: DetectorMode,
    /// Averaging window of the RMS detector.
    pub rms_window_s: f32,
    /// High-pass frequency of the detector's sidechain; `None` for none.
    pub sidechain_hz: Option<f32>,
    pub curve: Curve,
    pub attack_s: f32,
    pub release_s: f32,
    /// Frames the detector looks ahead; the audio is delayed by as many,
    /// and the gain starts falling before the signal arrives.
    pub lookahead: usize,
    /// Gain added after the curve, in dB. Changes ramp with the attack time
    /// (at least 5 ms), so switching on does not get ahead of the reduction.
    pub makeup_db: f32,
}

impl DynamicsParams {
    /// No change to the signal at any level.
    pub const UNITY: DynamicsParams = DynamicsParams {
        detector: DetectorMode::Peak,
        rms_window_s: 0.01,
        sidechain_hz: None,
        curve: Curve::UNITY,
        attack_s: 0.0,
        release_s: 0.0,
        lookahead: 0,
        makeup_db: 0.0,
    };
}

/// Levels of the last [`Dynamics::process`] call, taken together so that they
/// describe one point of the curve.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DynamicsLevels {
    /// Highest level the detector saw, relative to the reference, in dB.
    pub level_db: f32,
    /// Largest reduction of the curve, as a gain in dB (zero or below).
    pub reduction_db: f32,
    /// That reduction with the make-up gain.
    pub gain_db: f32,
}

/// One linked group of channels: the detector sees all of them (except
/// those left out of detection, such as an LFE), and the same gain reaches
/// all of them.
///
/// The group's channels are indices into the buffers given to
/// [`Dynamics::process`], as for [`Gate`].
pub struct Dynamics {
    sample_rate: f32,
    /// Length of the buffer table.
    channels: usize,
    /// Channels of the table the gain reaches.
    members: Box<[usize]>,
    /// Channels the detector listens to.
    detecting: Box<[usize]>,
    params: DynamicsParams,
    highpass: Option<HighPass>,
    highpass_state: Box<[HighPassState]>,
    ballistics: Ballistics,
    rms_smoothing: f32,
    makeup_ballistics: Ballistics,
    peaks: SlidingMax,
    delay: LookaheadDelay,
    // Envelope state, kept across parameter changes.
    mean_square: f32,
    reduction: Envelope,
    makeup: Envelope,
    /// Level the curve's 0 dB stands for, in dB above full scale.
    reference_db: f32,
    // Last block's end values and the last call's extremes, for meters.
    level_db: f32,
    peak_level_db: f32,
    lowest_reduction_db: f32,
    // Per-block scratch.
    power: [f32; BLOCK],
    gain: [f32; BLOCK],
}

impl Dynamics {
    /// A group of `channels` channels; `detect[c]` says whether channel `c`
    /// takes part in detection (a group with none detects on all of them).
    /// `max_lookahead` is the longest lookahead in frames that
    /// [`DynamicsParams::lookahead`] may ask for at any sample rate, for
    /// which memory is allocated now and never again.
    pub fn new(
        sample_rate: f32,
        detect: &[bool],
        max_lookahead: usize,
        params: DynamicsParams,
    ) -> Self {
        let members: Vec<usize> = (0..detect.len()).collect();
        let detecting: Vec<usize> = members.iter().copied().filter(|&c| detect[c]).collect();
        Self::for_group(
            sample_rate,
            detect.len(),
            &members,
            &detecting,
            max_lookahead,
            params,
        )
    }

    /// Like [`Dynamics::new`] for the `members` of a table of `channels`
    /// buffers; `detect` lists the members the detector listens to.
    pub fn for_group(
        sample_rate: f32,
        channels: usize,
        members: &[usize],
        detect: &[usize],
        max_lookahead: usize,
        params: DynamicsParams,
    ) -> Self {
        let detecting = if detect.is_empty() { members } else { detect };
        let silence = fastmath::power_to_db(0.0);
        let mut dynamics = Dynamics {
            sample_rate,
            channels,
            members: members.into(),
            detecting: detecting.into(),
            params,
            highpass: None,
            highpass_state: vec![HighPassState::default(); channels].into_boxed_slice(),
            ballistics: Ballistics::new(0.0, 0.0, sample_rate, AttackOn::FallingGain),
            rms_smoothing: 1.0,
            makeup_ballistics: Ballistics::new(0.0, 0.0, sample_rate, AttackOn::FallingGain),
            peaks: SlidingMax::new(max_lookahead + 1),
            delay: LookaheadDelay::new(members.len(), max_lookahead),
            mean_square: 0.0,
            reduction: Envelope::default(),
            makeup: Envelope::new(params.makeup_db, params.makeup_db),
            reference_db: 0.0,
            level_db: silence,
            peak_level_db: silence,
            lowest_reduction_db: 0.0,
            power: [0.0; BLOCK],
            gain: [0.0; BLOCK],
        };
        dynamics.set_params(params);
        dynamics
    }

    /// Takes new settings. Allocates nothing and keeps the envelope, so it
    /// may be called from the audio thread. A changed lookahead moves the
    /// audio by the difference: the host hides that step (a latency change
    /// announces it).
    pub fn set_params(&mut self, params: DynamicsParams) {
        let rate = self.sample_rate;
        if params.sidechain_hz != self.params.sidechain_hz
            || self.highpass.is_none() != params.sidechain_hz.is_none()
        {
            self.highpass = params.sidechain_hz.map(|f| HighPass::design(f, rate));
        }
        let attack_on = match params.curve.kind {
            CurveKind::Compress => AttackOn::FallingGain,
            CurveKind::Expand => AttackOn::RisingGain,
        };
        self.ballistics = Ballistics::new(params.attack_s, params.release_s, rate, attack_on);
        self.rms_smoothing = 1.0 - ballistics::coefficient(params.rms_window_s, rate);
        let detector_s = match params.detector {
            DetectorMode::Peak => 0.0,
            DetectorMode::Rms => params.rms_window_s,
        };
        let makeup_s = (params.attack_s + detector_s).max(MIN_MAKEUP_SECONDS);
        self.makeup_ballistics = Ballistics::new(makeup_s, makeup_s, rate, AttackOn::FallingGain);
        self.peaks.set_window(params.lookahead + 1);
        self.delay.set_delay(params.lookahead);
        self.params = params;
    }

    pub fn params(&self) -> &DynamicsParams {
        &self.params
    }

    /// Sets the level the curve's 0 dB stands for, in dB above full scale.
    /// A volume ahead of the group goes here, so thresholds follow the
    /// material and not the volume.
    pub fn set_reference_db(&mut self, reference_db: f32) {
        self.reference_db = reference_db;
    }

    /// The levels of the last [`Dynamics::process`] call.
    pub fn levels(&self) -> DynamicsLevels {
        DynamicsLevels {
            level_db: self.peak_level_db,
            reduction_db: self.lowest_reduction_db,
            gain_db: self.lowest_reduction_db + self.makeup.gain_db(),
        }
    }

    /// Takes over the detector and gain state of the groups this one
    /// replaces, so that new settings move the gain instead of restarting it.
    pub fn inherit(&mut self, previous: &[Dynamics]) {
        let of = |channel: &usize| previous.iter().find(|d| d.members.contains(channel));
        for &c in &self.members {
            if let Some(old) = of(&c)
                && let Some(state) = old.highpass_state.get(c)
            {
                self.highpass_state[c] = *state;
            }
        }
        if let Some(old) = self.members.first().and_then(of) {
            self.mean_square = old.mean_square;
            self.reduction = old.reduction;
            self.makeup = old.makeup;
            self.level_db = old.level_db;
            self.reference_db = old.reference_db;
        }
    }

    /// Whether the settings change nothing and the gain has come to rest, so
    /// the audio can be left alone.
    fn is_idle(&self) -> bool {
        self.params.curve == Curve::UNITY
            && self.params.makeup_db == 0.0
            && self.params.lookahead == 0
            && self.reduction.gain_db() == 0.0
            && self.makeup.gain_db() == 0.0
    }

    /// Frames of delay the group adds: the lookahead as set.
    pub fn latency(&self) -> usize {
        self.delay.delay()
    }

    /// The gain change applied at the end of the last block, in dB
    /// (zero or negative, make-up gain not included).
    pub fn gain_db(&self) -> f32 {
        self.reduction.gain_db()
    }

    /// The detector's level at the end of the last block, in dB.
    pub fn level_db(&self) -> f32 {
        self.level_db
    }

    /// Processes the group's channels in place: one slice per channel of the
    /// table, all of the same length. Never allocates or blocks. A table of
    /// any other size is left unprocessed.
    pub fn process(&mut self, buffers: &mut [&mut [f32]]) {
        debug_assert_eq!(buffers.len(), self.channels);
        if buffers.len() != self.channels {
            return;
        }
        self.peak_level_db = fastmath::power_to_db(0.0);
        self.lowest_reduction_db = 0.0;
        if self.is_idle() {
            // Stale detector state would be heard when the group wakes up.
            self.mean_square = 0.0;
            self.highpass_state.fill(HighPassState::default());
            return;
        }
        let frames = buffers.first().map_or(0, |b| b.len());
        let mut start = 0;
        while start < frames {
            let n = BLOCK.min(frames - start);
            self.detect(buffers, start, n);
            self.compute_gains(n);
            self.delay
                .process_channels(buffers, &self.members, start, n);
            for &c in &self.members {
                multiply(&mut buffers[c][start..start + n], &self.gain[..n]);
            }
            start += n;
        }
    }

    /// Fills `power[..n]` with the detector's power for frames
    /// `start..start + n`.
    fn detect(&mut self, buffers: &[&mut [f32]], start: usize, n: usize) {
        let power = &mut self.power[..n];
        detector::linked_magnitude(
            buffers,
            &self.detecting,
            start,
            self.highpass.as_ref(),
            &mut self.highpass_state,
            power,
        );
        detector::to_power(
            self.params.detector,
            self.rms_smoothing,
            &mut self.mean_square,
            power,
        );
        // An infinite sample would otherwise stay in the recursive state.
        if !self.mean_square.is_finite() {
            self.mean_square = 0.0;
        }
        if self.highpass.is_some() {
            for &c in &self.detecting {
                self.highpass_state[c].reset_if_not_finite();
            }
        }
    }

    /// Turns `power[..n]` into the linear gain for each frame, in `gain`.
    fn compute_gains(&mut self, n: usize) {
        let lookahead = self.params.lookahead > 0;
        let (curve, makeup) = (self.params.curve, self.params.makeup_db);
        let mut reduction = self.reduction;
        let mut makeup_gain = self.makeup;
        let mut level_db = self.level_db;
        let mut peak_level_db = self.peak_level_db;
        let mut lowest_db = self.lowest_reduction_db;
        for (power, out) in self.power[..n].iter().zip(&mut self.gain[..n]) {
            // With lookahead the gain follows the loudest of the window, so
            // it has fallen by the time that sample leaves the delay.
            let power = if lookahead {
                self.peaks.push(*power)
            } else {
                *power
            };
            level_db = power_to_db(power) - self.reference_db;
            let gain_db = reduction.step(&self.ballistics, curve.gain_db(level_db));
            peak_level_db = peak_level_db.max(level_db);
            lowest_db = lowest_db.min(gain_db);
            *out = gain_db + makeup_gain.step(&self.makeup_ballistics, makeup);
        }
        self.reduction = reduction;
        self.makeup = makeup_gain;
        self.level_db = level_db;
        self.peak_level_db = peak_level_db;
        self.lowest_reduction_db = lowest_db;
        to_linear(&mut self.gain[..n]);
    }
}

#[multiversion(targets("x86_64+avx2+fma", "x86_64+avx", "x86_64+sse4.1", "aarch64+neon"))]
fn to_linear(db: &mut [f32]) {
    for g in db.iter_mut() {
        *g = db_to_gain(*g);
    }
}

#[multiversion(targets("x86_64+avx2+fma", "x86_64+avx", "x86_64+sse4.1", "aarch64+neon"))]
fn multiply(samples: &mut [f32], gain: &[f32]) {
    for (s, g) in samples.iter_mut().zip(gain) {
        *s *= *g;
    }
}
