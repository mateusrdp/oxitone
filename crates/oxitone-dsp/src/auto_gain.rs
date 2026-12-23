//! Auto gain: brings each channel group to a target loudness.
//!
//! Every 100 ms a group's BS.1770 loudness over the last 3 s of audible
//! material sets the gain it should have; the gain moves there no faster
//! than the chosen rate and stays where it is over silence (D99). The
//! measurement is of the input, so there is no feedback loop. Channels a gate
//! holds closed are treated as silence, whatever their level. A volume applied
//! ahead of the input is taken back out of the measurement, so that the gain
//! does not undo it (D104).

use ebur128::{Channel, EbuR128, Mode};
use multiversion::multiversion;

use crate::dynamics::fastmath::db_to_gain;

/// Blocks below this loudness are silence: they are left out of the window,
/// and the gain holds.
pub const SILENCE_LUFS: f32 = -60.0;
/// The most the gain turns anything down, in dB.
pub const MAX_CUT_DB: f32 = 30.0;
/// Rate at which the gain returns to 0 dB when switched off, in dB/s: fast,
/// and still a ramp.
pub const BYPASS_DB_PER_S: f32 = 600.0;

/// Blocks in the loudness window: BS.1770 short-term, 3 s.
const WINDOW_BLOCKS: usize = 30;
/// Blocks needed before the gain moves: BS.1770 momentary, 400 ms.
const MIN_BLOCKS: usize = 4;
/// Channels one analyser can take.
const MAX_CHANNELS: usize = 64;
/// The constant term of BS.1770 loudness.
const OFFSET_LUFS: f64 = -0.691;

/// How a channel counts towards its group's loudness.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Weight {
    /// Front and rear speakers: weight 1.
    Unit,
    /// Speakers at the sides: weight 1.41.
    Side,
    /// Not measured (an LFE); it still receives the gain.
    Excluded,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AutoGainParams {
    /// Off returns the gain to 0 dB and stops measuring.
    pub enabled: bool,
    pub target_lufs: f32,
    pub max_boost_db: f32,
    /// How fast the gain may move, in dB/s.
    pub rate_db_per_s: f32,
}

/// What the meters show, taken from the first group that measures.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AutoGainLevels {
    /// Input loudness over the window; `-inf` before anything audible.
    pub loudness_lufs: f32,
    pub gain_db: f32,
}

/// Mean-square energy of the last audible blocks.
#[derive(Debug, Clone, Copy)]
struct Window {
    blocks: [f64; WINDOW_BLOCKS],
    next: usize,
    len: usize,
}

impl Window {
    const EMPTY: Window = Window {
        blocks: [0.0; WINDOW_BLOCKS],
        next: 0,
        len: 0,
    };

    fn push(&mut self, energy: f64) {
        self.blocks[self.next] = energy;
        self.next = (self.next + 1) % WINDOW_BLOCKS;
        self.len = (self.len + 1).min(WINDOW_BLOCKS);
    }

    fn loudness(&self) -> f32 {
        // Before the first wrap the filled blocks are the leading ones.
        let sum: f64 = self.blocks[..self.len].iter().sum();
        if self.len == 0 {
            f32::NEG_INFINITY
        } else {
            (OFFSET_LUFS + 10.0 * (sum / self.len as f64).log10()) as f32
        }
    }
}

struct Group {
    /// Channels that get the gain.
    members: Vec<usize>,
    /// Channels that are measured.
    measured: Vec<usize>,
    params: AutoGainParams,
    /// `None` while switched off.
    meter: Option<Box<EbuR128>>,
    window: Window,
    /// Loudness of the last block, counted once the next one is complete.
    held: Option<f64>,
    /// Input volume at the last block end, in dB.
    volume_db: f32,
    /// Frames until the current block is complete.
    block_left: usize,
    /// Whether the last complete block was above the silence threshold.
    audible: bool,
    /// Every measured channel is gated: the gain holds.
    gated: bool,
    /// The current block was gated for part of its length.
    tainted: bool,
    gain_db: f32,
}

impl Group {
    fn listen(&mut self, buffers: &[&mut [f32]], start: usize, frames: usize) {
        let Some(meter) = &mut self.meter else {
            return;
        };
        let mut planes: [&[f32]; MAX_CHANNELS] = [&[]; MAX_CHANNELS];
        for (plane, &c) in planes.iter_mut().zip(&self.measured) {
            *plane = &buffers[c][start..start + frames];
        }
        // Fails only on a plane count or length mismatch, which cannot happen.
        let _ = meter.add_frames_planar_f32(&planes[..self.measured.len()]);
    }

    fn end_block(&mut self, volume_db: f32) {
        let Some(meter) = &mut self.meter else {
            return;
        };
        // Reading one block and keeping the window here costs a thirtieth of
        // the crate's short-term query, which sums 3 s of audio (D98).
        let loudness = meter.loudness_window(100).unwrap_or(f64::NEG_INFINITY);
        if loudness.is_nan() || loudness == f64::INFINITY {
            // A non-finite sample would otherwise stay in the filters.
            meter.reset();
            self.held = None;
            self.audible = false;
            return;
        }
        // A block that straddles the gate would read quieter than the voice
        // in it, so only blocks heard in full are measured. The block held
        // from before the gate closed is clean and still counts.
        if self.tainted {
            self.tainted = self.gated;
            if let Some(clean) = self.held.take() {
                self.measure(clean);
            }
            return;
        }
        // The volume is reported apart from the audio it scales, so the blocks
        // around a change cannot be matched to it: they are dropped, which
        // takes holding each block until the next one is complete.
        if volume_db != self.volume_db {
            self.volume_db = volume_db;
            self.held = None;
            return;
        }
        if let Some(previous) = self.held.replace(loudness - f64::from(volume_db)) {
            self.measure(previous);
        }
    }

    fn measure(&mut self, loudness: f64) {
        self.audible = loudness > f64::from(SILENCE_LUFS);
        if self.audible {
            self.window
                .push(10f64.powf((loudness - OFFSET_LUFS) / 10.0));
        }
    }

    /// The gain to move towards.
    fn goal(&self) -> f32 {
        if !self.params.enabled {
            return 0.0;
        }
        let wanted = if self.audible && !self.gated && self.window.len >= MIN_BLOCKS {
            self.params.target_lufs - self.window.loudness()
        } else {
            self.gain_db
        };
        // The limits apply over silence too, so lowering one takes effect.
        wanted.clamp(-MAX_CUT_DB, self.params.max_boost_db)
    }

    fn apply(&mut self, buffers: &mut [&mut [f32]], start: usize, frames: usize, rate: f32) {
        let limit = if self.params.enabled {
            self.params.rate_db_per_s
        } else {
            BYPASS_DB_PER_S
        };
        let step = frames as f32 * limit / rate;
        let end = self.gain_db + (self.goal() - self.gain_db).clamp(-step, step);
        if self.gain_db == 0.0 && end == 0.0 {
            return;
        }
        let from = db_to_gain(self.gain_db);
        let slope = (db_to_gain(end) - from) / frames as f32;
        for &c in &self.members {
            ramp(&mut buffers[c][start..start + frames], from, slope);
        }
        self.gain_db = end;
    }

    fn idle(&self) -> bool {
        !self.params.enabled && self.gain_db == 0.0
    }
}

/// Multiplies by a gain that rises by `slope` per sample from `from`.
#[multiversion(targets("x86_64+avx2+fma", "x86_64+avx", "x86_64+sse4.1", "aarch64+neon"))]
fn ramp(samples: &mut [f32], from: f32, slope: f32) {
    if slope == 0.0 {
        for s in samples {
            *s *= from;
        }
    } else {
        for (i, s) in samples.iter_mut().enumerate() {
            // A signed index converts to float in SIMD; `usize` does not.
            *s *= from + slope * (i as i32 + 1) as f32;
        }
    }
}

/// The auto gain of one set of channel groups.
pub struct AutoGain {
    sample_rate: f32,
    /// Frames in a 100 ms block.
    block: usize,
    groups: Vec<Group>,
    /// Volume already applied to the input, in dB.
    volume_db: f32,
}

impl AutoGain {
    /// `weights` has one entry per channel; `groups` lists each group's
    /// channels and parameters. A group with nothing to measure joins the
    /// first group that has, and takes its gain (D100).
    pub fn new<'a>(
        sample_rate: f64,
        weights: &[Weight],
        groups: impl IntoIterator<Item = (&'a [usize], AutoGainParams)>,
    ) -> Self {
        let rate = sample_rate.round() as u32;
        let block = (rate as usize + 5) / 10;
        let mut built: Vec<Group> = Vec::new();
        let mut unmeasured: Vec<usize> = Vec::new();
        for (members, params) in groups {
            let measured: Vec<usize> = members
                .iter()
                .copied()
                .filter(|&c| weights[c] != Weight::Excluded)
                .take(MAX_CHANNELS)
                .collect();
            if measured.is_empty() {
                unmeasured.extend_from_slice(members);
                continue;
            }
            let meter = params
                .enabled
                .then(|| analyser(rate, &measured, weights))
                .flatten();
            built.push(Group {
                members: members.to_vec(),
                measured,
                params,
                meter,
                window: Window::EMPTY,
                held: None,
                volume_db: 0.0,
                block_left: block,
                audible: false,
                gated: false,
                tainted: false,
                gain_db: 0.0,
            });
        }
        if let Some(first) = built.first_mut() {
            first.members.extend(unmeasured);
        }
        AutoGain {
            sample_rate: sample_rate as f32,
            block,
            groups: built,
            volume_db: 0.0,
        }
    }

    /// Carries on from the gain and loudness that an earlier instance
    /// published for each group's first channel.
    pub fn resume(&mut self, levels: impl Fn(usize) -> AutoGainLevels) {
        for group in self.groups.iter_mut().filter(|g| g.params.enabled) {
            let levels = levels(group.members[0]);
            group.gain_db = levels.gain_db.clamp(-MAX_CUT_DB, group.params.max_boost_db);
            if levels.loudness_lufs > SILENCE_LUFS {
                let energy = 10f64.powf((f64::from(levels.loudness_lufs) - OFFSET_LUFS) / 10.0);
                for _ in 0..WINDOW_BLOCKS {
                    group.window.push(energy);
                }
            }
        }
    }

    /// Takes over from `old`: a group measuring the same channels keeps its
    /// analyser; any other starts with the gain and window of the old group
    /// its first channel was in. A group that was off hands over its gain
    /// only, since its window is out of date. Swaps only, so safe on the
    /// audio thread.
    pub fn inherit(&mut self, old: &mut AutoGain) {
        for group in &mut self.groups {
            if let Some(same) = old.groups.iter_mut().find(|o| o.measured == group.measured) {
                if group.meter.is_some() && same.meter.is_some() {
                    std::mem::swap(&mut group.meter, &mut same.meter);
                    group.block_left = same.block_left;
                    group.audible = same.audible;
                    group.tainted = same.tainted;
                }
                if same.params.enabled {
                    group.window = same.window;
                    group.held = same.held;
                }
                group.volume_db = same.volume_db;
                group.gain_db = same.gain_db;
            } else if let Some(from) = old
                .groups
                .iter()
                .find(|o| o.members.contains(&group.members[0]))
            {
                if from.params.enabled {
                    group.window = from.window;
                }
                group.volume_db = from.volume_db;
                group.gain_db = from.gain_db;
            }
        }
    }

    /// Sets the linear gain already applied to the input, such as a volume
    /// control's.
    pub fn set_volume(&mut self, linear: f32) {
        // The floor keeps a volume of zero finite.
        self.volume_db = 20.0 * linear.max(1e-6).log10();
    }

    /// Sets the channels, one bit each, that a gate ahead held closed during
    /// the audio about to be processed.
    pub fn set_gated(&mut self, channels: u64) {
        let gated = |c: usize| c < u64::BITS as usize && channels & (1 << c) != 0;
        for group in &mut self.groups {
            group.gated = group.measured.iter().all(|&c| gated(c));
            group.tainted |= group.gated;
        }
    }

    /// Whether any group is switched on.
    pub fn is_enabled(&self) -> bool {
        self.groups.iter().any(|g| g.params.enabled)
    }

    /// Whether every group is off and at 0 dB, so there is nothing to do.
    pub fn is_idle(&self) -> bool {
        self.groups.iter().all(Group::idle)
    }

    /// Processes planar buffers in place. Never allocates or blocks.
    pub fn process(&mut self, buffers: &mut [&mut [f32]]) {
        let frames = buffers.first().map_or(0, |b| b.len());
        for group in self.groups.iter_mut().filter(|g| !g.idle()) {
            let mut start = 0;
            while start < frames {
                let n = (frames - start).min(group.block_left);
                group.listen(buffers, start, n);
                group.apply(buffers, start, n, self.sample_rate);
                group.block_left -= n;
                if group.block_left == 0 {
                    group.block_left = self.block;
                    group.end_block(self.volume_db);
                }
                start += n;
            }
        }
    }

    /// The first group's levels.
    pub fn levels(&self) -> AutoGainLevels {
        let first = self.group_levels().next();
        first.map_or(
            AutoGainLevels {
                loudness_lufs: f32::NEG_INFINITY,
                gain_db: 0.0,
            },
            |(_, levels)| levels,
        )
    }

    /// Every group's channels and levels.
    pub fn group_levels(&self) -> impl Iterator<Item = (&[usize], AutoGainLevels)> {
        self.groups.iter().map(|g| {
            let levels = AutoGainLevels {
                loudness_lufs: g.window.loudness(),
                gain_db: g.gain_db,
            };
            (g.members.as_slice(), levels)
        })
    }
}

/// A momentary-mode analyser over `measured`; `None` for a format the crate
/// cannot take, which leaves the group's gain where it is.
fn analyser(rate: u32, measured: &[usize], weights: &[Weight]) -> Option<Box<EbuR128>> {
    let mut meter = EbuR128::new(measured.len() as u32, rate, Mode::M).ok()?;
    for (i, &c) in measured.iter().enumerate() {
        let channel = match weights[c] {
            Weight::Side => Channel::LeftSurround,
            _ => Channel::Left,
        };
        meter.set_channel(i as u32, channel).ok()?;
    }
    Some(Box::new(meter))
}
