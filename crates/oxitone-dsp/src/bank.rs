//! Multichannel biquad cascade with SIMD across channels.
//!
//! Channels are grouped into blocks of `L` lanes. Each block is transposed
//! into a small lane-interleaved scratch buffer, every stage then runs over
//! the whole chunk with its coefficients and state held in registers, and the
//! result is transposed back. Running stage-major keeps the per-frame
//! recurrence free of memory traffic; running lanes in parallel turns the
//! inner loop into one vector operation per lane block.
//!
//! The structure is transposed direct form II. Coefficients and state are
//! generic so the precision can be chosen by benchmark (see
//! `docs/decisions.md`); [`Bank`] is the chosen configuration.

use std::ops::{Add, Mul, Sub};

use multiversion::multiversion;

use crate::biquad::Coefficients;

/// Frames per transposed chunk; small enough that two scratch buffers stay
/// in L1 even for wide lanes.
const CHUNK: usize = 64;

/// Duration of the crossfade that follows a coefficient change.
pub const FADE_SECONDS: f64 = 0.01;

/// Floating-point type used for filter coefficients and state.
pub trait Real:
    Copy
    + Default
    + Send
    + Sync
    + 'static
    + Add<Output = Self>
    + Sub<Output = Self>
    + Mul<Output = Self>
{
    fn from_f64(v: f64) -> Self;
    fn from_f32(v: f32) -> Self;
    fn to_f32(self) -> f32;
}

impl Real for f32 {
    fn from_f64(v: f64) -> Self {
        v as f32
    }
    fn from_f32(v: f32) -> Self {
        v
    }
    fn to_f32(self) -> f32 {
        self
    }
}

impl Real for f64 {
    fn from_f64(v: f64) -> Self {
        v
    }
    fn from_f32(v: f32) -> Self {
        v as f64
    }
    fn to_f32(self) -> f32 {
        self as f32
    }
}

/// Per-lane coefficients `[b0, b1, b2, a1, a2]` of one stage.
type StageCoeffs<T, const L: usize> = [[T; L]; 5];
/// Per-lane TDF-II state `[s1, s2]` of one stage.
type StageState<T, const L: usize> = [[T; L]; 2];

#[derive(Debug, Clone)]
struct LaneBlock<T, const L: usize> {
    first_channel: usize,
    width: usize,
    coeffs: Vec<StageCoeffs<T, L>>,
    state: Vec<StageState<T, L>>,
}

/// Coefficients and filter state for every channel, built on the control
/// side and handed to the audio thread as a whole.
#[derive(Debug, Clone)]
pub struct BankState<T, const L: usize> {
    channels: usize,
    blocks: Vec<LaneBlock<T, L>>,
}

impl<T: Real, const L: usize> BankState<T, L> {
    /// Packs per-channel stage lists into lane blocks. Lanes with fewer stages
    /// than their block's longest list are padded with identity stages.
    pub fn new<S: AsRef<[Coefficients]>>(channel_stages: &[S]) -> Self {
        let blocks = channel_stages
            .chunks(L)
            .enumerate()
            .map(|(index, lanes)| {
                let depth = lanes.iter().map(|s| s.as_ref().len()).max().unwrap_or(0);
                let coeffs = (0..depth)
                    .map(|stage| {
                        let mut c = [[T::default(); L]; 5];
                        for lane in 0..L {
                            let k = lanes
                                .get(lane)
                                .and_then(|s| s.as_ref().get(stage))
                                .unwrap_or(&Coefficients::IDENTITY);
                            for (slot, v) in c.iter_mut().zip([k.b0, k.b1, k.b2, k.a1, k.a2]) {
                                slot[lane] = T::from_f64(v);
                            }
                        }
                        c
                    })
                    .collect();
                LaneBlock {
                    first_channel: index * L,
                    width: lanes.len(),
                    coeffs,
                    state: vec![[[T::default(); L]; 2]; depth],
                }
            })
            .collect();
        BankState {
            channels: channel_stages.len(),
            blocks,
        }
    }

    /// A bank that passes every channel through unchanged.
    pub fn passthrough(channels: usize) -> Self {
        Self::new(&vec![[Coefficients::IDENTITY; 0]; channels])
    }

    pub fn channels(&self) -> usize {
        self.channels
    }

    /// Whether processing can be skipped entirely.
    pub fn is_empty(&self) -> bool {
        self.blocks.iter().all(|b| b.coeffs.is_empty())
    }

    fn reset(&mut self) {
        for block in &mut self.blocks {
            block.state.fill([[T::default(); L]; 2]);
        }
    }

    /// Takes over filter state from `previous` for blocks whose stage layout
    /// is unchanged. In the common case (one parameter of one band moves)
    /// stage `i` is the same band before and after, so continuing its state
    /// avoids a fresh transient.
    fn inherit_state(&mut self, previous: &Self) {
        for (new, old) in self.blocks.iter_mut().zip(&previous.blocks) {
            if new.state.len() == old.state.len() {
                new.state.copy_from_slice(&old.state);
            } else {
                new.state.fill([[T::default(); L]; 2]);
            }
        }
    }
}

/// Real-time side of a biquad cascade over all channels.
///
/// Coefficient changes arrive as a complete [`BankState`] and are
/// crossfaded in over [`FADE_SECONDS`]; the replaced state is handed back
/// through [`BiquadBank::take_retired`] so it is never dropped on the audio
/// thread.
pub struct BiquadBank<T, const L: usize> {
    active: Box<BankState<T, L>>,
    fading_out: Option<Box<BankState<T, L>>>,
    retired: Option<Box<BankState<T, L>>>,
    fade_len: usize,
    fade_pos: usize,
}

/// The configuration used by OxiTone: f64 coefficients and state, four
/// channels per vector. See `docs/decisions.md` for the measurements.
pub type Bank = BiquadBank<f64, 4>;
/// Control-side state matching [`Bank`].
pub type BankData = BankState<f64, 4>;

impl<T: Real, const L: usize> BiquadBank<T, L> {
    pub fn new(state: Box<BankState<T, L>>, sample_rate: f64) -> Self {
        BiquadBank {
            active: state,
            fading_out: None,
            retired: None,
            fade_len: fade_frames(sample_rate),
            fade_pos: 0,
        }
    }

    pub fn channels(&self) -> usize {
        self.active.channels
    }

    /// Updates the crossfade length and clears filter state. Not real-time
    /// safe only in the sense that it discards history; it never allocates.
    pub fn prepare(&mut self, sample_rate: f64) {
        self.fade_len = fade_frames(sample_rate);
        self.active.reset();
        if let Some(old) = self.fading_out.take() {
            self.retired = Some(old);
        }
    }

    /// Whether a new state can be accepted now.
    pub fn can_transition(&self) -> bool {
        self.fading_out.is_none() && self.retired.is_none()
    }

    /// Starts crossfading to `next`. Returns it unchanged if a previous
    /// transition is still running or its retired state was not collected,
    /// or if the channel count does not match.
    pub fn begin_transition(
        &mut self,
        mut next: Box<BankState<T, L>>,
    ) -> Result<(), Box<BankState<T, L>>> {
        if !self.can_transition() || next.channels != self.active.channels {
            return Err(next);
        }
        next.inherit_state(&self.active);
        let previous = std::mem::replace(&mut self.active, next);
        if previous.is_empty() && self.active.is_empty() {
            self.retired = Some(previous);
        } else {
            self.fading_out = Some(previous);
            self.fade_pos = 0;
        }
        Ok(())
    }

    /// Hands back the state replaced by the last completed transition.
    pub fn take_retired(&mut self) -> Option<Box<BankState<T, L>>> {
        self.retired.take()
    }

    /// Processes planar buffers in place, one slice per channel, all of the
    /// same length. Never allocates, locks or blocks.
    pub fn process(&mut self, buffers: &mut [&mut [f32]]) {
        debug_assert_eq!(buffers.len(), self.active.channels);
        let frames = buffers.first().map_or(0, |b| b.len());
        match self.fading_out.as_deref_mut() {
            None => {
                if !self.active.is_empty() {
                    process_plain(&mut self.active, buffers, frames);
                }
            }
            Some(old) => {
                process_fading(
                    old,
                    &mut self.active,
                    buffers,
                    frames,
                    self.fade_pos,
                    self.fade_len,
                );
                self.fade_pos += frames;
                if self.fade_pos >= self.fade_len {
                    self.retired = self.fading_out.take();
                }
            }
        }
    }
}

fn fade_frames(sample_rate: f64) -> usize {
    ((sample_rate * FADE_SECONDS) as usize).max(1)
}

fn process_plain<T: Real, const L: usize>(
    bank: &mut BankState<T, L>,
    buffers: &mut [&mut [f32]],
    frames: usize,
) {
    let mut scratch = [[T::default(); L]; CHUNK];
    for block in bank.blocks.iter_mut().filter(|b| !b.coeffs.is_empty()) {
        let channels = &mut buffers[block.first_channel..block.first_channel + block.width];
        for start in (0..frames).step_by(CHUNK) {
            let len = CHUNK.min(frames - start);
            let chunk = &mut scratch[..len];
            gather(channels, start, chunk);
            run_stages(chunk, &block.coeffs, &mut block.state);
            scatter(chunk, channels, start);
        }
    }
}

fn process_fading<T: Real, const L: usize>(
    old: &mut BankState<T, L>,
    new: &mut BankState<T, L>,
    buffers: &mut [&mut [f32]],
    frames: usize,
    fade_pos: usize,
    fade_len: usize,
) {
    let mut a = [[T::default(); L]; CHUNK];
    let mut b = [[T::default(); L]; CHUNK];
    let step = 1.0 / fade_len as f64;
    for (new_block, old_block) in new.blocks.iter_mut().zip(old.blocks.iter_mut()) {
        if new_block.coeffs.is_empty() && old_block.coeffs.is_empty() {
            continue;
        }
        let first = new_block.first_channel;
        let channels = &mut buffers[first..first + new_block.width];
        for start in (0..frames).step_by(CHUNK) {
            let len = CHUNK.min(frames - start);
            let (new_chunk, old_chunk) = (&mut a[..len], &mut b[..len]);
            gather(channels, start, new_chunk);
            old_chunk.copy_from_slice(new_chunk);
            run_stages(new_chunk, &new_block.coeffs, &mut new_block.state);
            run_stages(old_chunk, &old_block.coeffs, &mut old_block.state);
            for (n, (x, y)) in new_chunk.iter_mut().zip(old_chunk.iter()).enumerate() {
                // Linear (equal-gain) fade: both paths are strongly
                // correlated, so equal-power would bump the level mid-fade.
                let t = T::from_f64((((fade_pos + start + n) as f64) * step).min(1.0));
                let u = T::from_f64(1.0) - t;
                for lane in 0..L {
                    x[lane] = x[lane] * t + y[lane] * u;
                }
            }
            scatter(new_chunk, channels, start);
        }
    }
}

#[inline(always)]
fn gather<T: Real, const L: usize>(channels: &[&mut [f32]], start: usize, out: &mut [[T; L]]) {
    for (n, frame) in out.iter_mut().enumerate() {
        for (lane, slot) in frame.iter_mut().enumerate() {
            *slot = channels
                .get(lane)
                .map_or(T::default(), |c| T::from_f32(c[start + n]));
        }
    }
}

#[inline(always)]
fn scatter<T: Real, const L: usize>(input: &[[T; L]], channels: &mut [&mut [f32]], start: usize) {
    for (lane, channel) in channels.iter_mut().enumerate() {
        for (n, frame) in input.iter().enumerate() {
            channel[start + n] = frame[lane].to_f32();
        }
    }
}

/// Runs every stage over the chunk. Dispatched at runtime to the best
/// available instruction set so release binaries stay portable.
///
/// Each stage's per-frame recurrence is a chain of dependent multiply-adds,
/// so a single stage is bound by FMA latency, not throughput. Stages are
/// therefore run in groups of four per frame loop: the four recurrences are
/// independent across frames and the CPU overlaps them.
#[multiversion(targets("x86_64+avx2+fma", "x86_64+avx", "x86_64+sse4.1", "aarch64+neon"))]
fn run_stages<T: Real, const L: usize>(
    chunk: &mut [[T; L]],
    coeffs: &[StageCoeffs<T, L>],
    state: &mut [StageState<T, L>],
) {
    let mut coeffs = coeffs.chunks_exact(4);
    let mut state = state.chunks_exact_mut(4);
    for (c, s) in (&mut coeffs).zip(&mut state) {
        run_fused::<T, L, 4>(chunk, c, s);
    }
    for (c, s) in coeffs.remainder().iter().zip(state.into_remainder()) {
        run_fused::<T, L, 1>(chunk, std::slice::from_ref(c), std::slice::from_mut(s));
    }
}

/// Runs `K` consecutive stages per frame (transposed direct form II).
#[inline(always)]
fn run_fused<T: Real, const L: usize, const K: usize>(
    chunk: &mut [[T; L]],
    coeffs: &[StageCoeffs<T, L>],
    state: &mut [StageState<T, L>],
) {
    let c: [StageCoeffs<T, L>; K] = std::array::from_fn(|k| coeffs[k]);
    let mut s: [StageState<T, L>; K] = std::array::from_fn(|k| state[k]);
    for frame in chunk.iter_mut() {
        let mut v = *frame;
        for k in 0..K {
            let [b0, b1, b2, a1, a2] = c[k];
            let [s1, s2] = &mut s[k];
            for lane in 0..L {
                let x = v[lane];
                let y = b0[lane] * x + s1[lane];
                s1[lane] = b1[lane] * x - a1[lane] * y + s2[lane];
                s2[lane] = b2[lane] * x - a2[lane] * y;
                v[lane] = y;
            }
        }
        *frame = v;
    }
    state[..K].copy_from_slice(&s);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::biquad::{BiquadSpec, FilterKind};

    const FS: f64 = 48_000.0;

    fn bell(freq: f64, gain_db: f64) -> Coefficients {
        Coefficients::design(
            &BiquadSpec {
                kind: FilterKind::Bell,
                freq,
                gain_db,
                q: 1.0,
            },
            FS,
        )
    }

    /// Scalar f64 reference implementation.
    fn reference(stages: &[Coefficients], input: &[f32]) -> Vec<f32> {
        let mut state = vec![(0.0f64, 0.0f64); stages.len()];
        input
            .iter()
            .map(|&x| {
                let mut v = x as f64;
                for (c, s) in stages.iter().zip(state.iter_mut()) {
                    let y = c.b0 * v + s.0;
                    s.0 = c.b1 * v - c.a1 * y + s.1;
                    s.1 = c.b2 * v - c.a2 * y;
                    v = y;
                }
                v as f32
            })
            .collect()
    }

    fn noise(len: usize, seed: u32) -> Vec<f32> {
        let mut x = seed.wrapping_mul(747_796_405).wrapping_add(1);
        (0..len)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                (x as f32 / u32::MAX as f32) * 2.0 - 1.0
            })
            .collect()
    }

    fn check_against_reference<T: Real, const L: usize>(channels: usize, tol: f32) {
        let per_channel: Vec<Vec<Coefficients>> = (0..channels)
            .map(|c| {
                (0..(c % 3 + 1))
                    .map(|k| bell(100.0 * (k + c + 1) as f64, 6.0))
                    .collect()
            })
            .collect();
        let inputs: Vec<Vec<f32>> = (0..channels).map(|c| noise(1000, c as u32)).collect();
        let mut buffers = inputs.clone();
        let mut bank = BiquadBank::<T, L>::new(Box::new(BankState::new(&per_channel)), FS);
        // Uneven block sizes exercise chunk boundaries.
        let mut offset = 0;
        for len in [1, 63, 64, 65, 300, 507] {
            let mut slices: Vec<&mut [f32]> = buffers
                .iter_mut()
                .map(|b| &mut b[offset..offset + len])
                .collect();
            bank.process(&mut slices);
            offset += len;
        }
        for c in 0..channels {
            let expected = reference(&per_channel[c], &inputs[c]);
            for (a, b) in buffers[c].iter().zip(&expected) {
                assert!((a - b).abs() <= tol, "channel {c}: {a} vs {b}");
            }
        }
    }

    #[test]
    fn matches_scalar_reference_for_any_channel_count() {
        for channels in [1, 2, 3, 6, 8, 11] {
            check_against_reference::<f64, 4>(channels, 1e-6);
            check_against_reference::<f64, 8>(channels, 1e-6);
            check_against_reference::<f32, 8>(channels, 1e-3);
        }
    }

    #[test]
    fn empty_bank_is_passthrough() {
        let mut bank = Bank::new(Box::new(BankData::passthrough(3)), FS);
        let input = noise(256, 9);
        let mut buffers = vec![input.clone(); 3];
        let mut slices: Vec<&mut [f32]> = buffers.iter_mut().map(|b| b.as_mut_slice()).collect();
        bank.process(&mut slices);
        assert!(buffers.iter().all(|b| *b == input));
    }

    #[test]
    fn transition_is_smooth_and_retires_old_state() {
        let sine: Vec<f32> = (0..4800)
            .map(|n| (2.0 * std::f64::consts::PI * 1000.0 * n as f64 / FS).sin() as f32 * 0.5)
            .collect();
        let mut bank = Bank::new(Box::new(BankData::new(&[vec![bell(1000.0, -12.0)]])), FS);
        let mut out = sine.clone();
        let (first, second) = out.split_at_mut(2400);
        bank.process(&mut [first]);
        let next = Box::new(BankData::new(&[vec![bell(1000.0, 12.0)]]));
        assert!(bank.begin_transition(next).is_ok());
        assert!(!bank.can_transition());
        bank.process(&mut [second]);
        assert!(bank.take_retired().is_some());
        assert!(bank.can_transition());

        // A +24 dB jump at 1 kHz: the largest sample-to-sample step must stay
        // close to what the final sine itself produces.
        let max_step = out
            .windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0, f32::max);
        let sine_step = 2.0 * std::f32::consts::PI * 1000.0 / FS as f32 * 0.5 * 4.0;
        assert!(max_step <= sine_step * 1.05, "{max_step} > {sine_step}");
    }

    #[test]
    fn rejects_mismatched_or_overlapping_transitions() {
        let mut bank = Bank::new(Box::new(BankData::passthrough(2)), FS);
        assert!(
            bank.begin_transition(Box::new(BankData::passthrough(3)))
                .is_err()
        );
        let one = Box::new(BankData::new(&[vec![bell(500.0, 3.0)], vec![]]));
        assert!(bank.begin_transition(one.clone()).is_ok());
        assert!(bank.begin_transition(one).is_err());
    }

    #[test]
    fn low_frequency_high_q_stays_accurate() {
        // 20 Hz, Q 10 at 48 kHz: poles very close to z = 1. Compare the
        // steady-state gain at the centre against the design target.
        let c = Coefficients::design(
            &BiquadSpec {
                kind: FilterKind::Bell,
                freq: 20.0,
                gain_db: 12.0,
                q: 10.0,
            },
            FS,
        );
        let len = 48_000 * 4;
        let input: Vec<f32> = (0..len)
            .map(|n| (2.0 * std::f64::consts::PI * 20.0 * n as f64 / FS).sin() as f32)
            .collect();
        let mut out = input.clone();
        let mut bank = Bank::new(Box::new(BankData::new(&[vec![c]])), FS);
        bank.process(&mut [out.as_mut_slice()]);
        let peak = out[len / 2..].iter().fold(0.0f32, |m, v| m.max(v.abs()));
        let db = 20.0 * peak.log10();
        assert!((db - 12.0).abs() < 0.05, "{db}");
    }
}
