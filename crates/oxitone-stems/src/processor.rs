//! The audio thread's side: hands the input to the worker, and plays the
//! original minus the stems, or the original alone when they are not there.

use std::cell::UnsafeCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, Ordering};

use oxitone_core::processor::{REORDER_FADE_SECONDS, REORDER_WARMUP_SECONDS};
use oxitone_core::{StateReceiver, StateSender, handover};

use crate::settings::Timing;
use crate::{STEMS, StreamFormat};
use oxitone_core::ring::{Ring, load};
use oxitone_core::wake::Wake;

/// How long a change of a removal amount takes.
const AMOUNT_RAMP_S: f32 = 0.02;
/// How long the change to new settings takes.
const SWITCH_S: f32 = 0.05;
/// More than this is processed in parts, so that no part crosses two hops.
const LONGEST_PART: usize = 1024;
/// Largest block that two chains can share.
const LONGEST_BLOCK: usize = 8192;

/// The channels of the stream that are separated together, as left and right.
/// A channel on its own takes both places.
pub type Pair = [usize; 2];

/// What the audio thread tells the other threads.
pub(crate) struct Shared {
    /// Removal amounts of each channel, as `f32` bits. Those of stems that the
    /// model does not have are never read.
    pub amounts: Box<[[AtomicU32; STEMS.len()]]>,
    pub delay: AtomicU64,
    pub late: AtomicU64,
    /// Least time in frames that finished stems were ahead of their use.
    pub slack: AtomicI64,
}

/// How much of each stem is removed from each channel, from 0 to 1. Changes
/// take effect at once, as a short ramp.
#[derive(Clone)]
pub struct Amounts(Arc<Shared>);

impl Amounts {
    pub fn set(&self, channel: usize, stem: usize, amount: f32) {
        let amount = if amount.is_nan() {
            0.0
        } else {
            amount.clamp(0.0, 1.0)
        };
        self.0.amounts[channel][stem].store(amount.to_bits(), Ordering::Relaxed);
    }
}

/// The control side's end of a [`StemProcessor`], for the worker.
pub struct Link {
    pub(crate) format: StreamFormat,
    pub(crate) taps: StateSender<Tap>,
    pub(crate) shared: Arc<Shared>,
    /// The audio heard, while the plugin is on.
    pub(crate) input: Option<Arc<Ring>>,
}

impl Link {
    pub fn amounts(&self) -> Amounts {
        Amounts(self.shared.clone())
    }
}

/// One set of settings as the audio thread sees it: a delay, and the stems that
/// are taken from the delayed original.
pub(crate) struct Tap {
    /// Without it, the original plays as it comes.
    input: Option<Arc<Ring>>,
    wake: Option<Arc<Wake>>,
    delay: u64,
    stems: Option<Arc<Ring>>,
    /// Of one pair.
    stem_channels: usize,
    hop: u64,
    /// Input position at which the worker is woken next.
    next_wake: u64,
    /// 0 plays the original, 1 the original without the removed stems.
    gain: f32,
    step: f32,
    full: bool,
}

impl Tap {
    /// Plays the original without a delay. `wake` is called once whatever was
    /// heard before can be freed.
    pub fn bypass(wake: Option<Arc<Wake>>) -> Self {
        Self {
            input: None,
            wake,
            delay: 0,
            stems: None,
            stem_channels: 0,
            hop: 1,
            next_wake: u64::MAX,
            gain: 0.0,
            step: 0.0,
            full: false,
        }
    }

    /// Plays the delayed original.
    pub fn original(timing: &Timing, input: Arc<Ring>, wake: Arc<Wake>) -> Self {
        Self {
            input: Some(input),
            delay: timing.delay() as u64,
            hop: timing.hop() as u64,
            stem_channels: timing.stem_channels,
            step: 1.0 / timing.late_fade as f32,
            ..Self::bypass(Some(wake))
        }
    }

    /// Wakes the worker for every hop from `next_wake` on.
    pub fn with_stems(self, stems: Option<Arc<Ring>>, next_wake: u64) -> Self {
        Self {
            stems,
            next_wake,
            ..self
        }
    }

    fn available(&self) -> (u64, u64) {
        let stems = self.stems.as_ref();
        stems.map_or((0, 0), |stems| (stems.start(), stems.end()))
    }

    /// Whether everything it plays, `frames` before the end, was really heard.
    fn is_filled(&self, frames: usize) -> bool {
        self.input
            .as_ref()
            .is_none_or(|input| input.end() >= input.start() + self.delay + frames as u64)
    }

    fn wake_if_due(&mut self) {
        let (Some(input), Some(wake)) = (&self.input, &self.wake) else {
            return;
        };
        let end = input.end();
        if self.next_wake <= end {
            // More than one hop is behind only just after a switch.
            let hops = (end - self.next_wake) / self.hop + 1;
            self.next_wake += hops * self.hop;
            wake.wake();
        }
    }

    /// Frame `back` frames before the end of the input.
    fn frame(&mut self, back: u64, (start, end): (u64, u64)) -> Frame<'_> {
        let Some(input) = &self.input else {
            return Frame::default();
        };
        let position = input.end() - back - self.delay;
        let stems = match &self.stems {
            Some(stems) if (start..end).contains(&position) => {
                // Fades out before the stems end, whether or not more arrive.
                let left = (end - position - 1) as f32 * self.step;
                self.gain = (self.gain + self.step).min(left).min(1.0);
                stems.frame(position)
            }
            _ => {
                self.gain = 0.0;
                &[]
            }
        };
        Frame {
            original: input.frame(position),
            stems,
            stem_channels: self.stem_channels,
            gain: self.gain,
        }
    }
}

#[derive(Default)]
struct Frame<'a> {
    original: &'a [AtomicU32],
    stems: &'a [AtomicU32],
    stem_channels: usize,
    gain: f32,
}

impl Frame<'_> {
    fn sample(&self, side: usize, live: f32, amounts: &[f32; STEMS.len()]) -> f32 {
        let Some(original) = self.original.get(side) else {
            return live;
        };
        let mut out = load(original);
        if self.gain > 0.0 {
            let stems = &self.stems[side / 2 * self.stem_channels..][..self.stem_channels];
            for (stem, amount) in stems.as_chunks::<2>().0.iter().zip(amounts) {
                out -= self.gain * amount * load(&stem[side % 2]);
            }
        }
        out
    }
}

struct State {
    /// Frames processed.
    clock: u64,
    taps: StateReceiver<Tap>,
    shared: Arc<Shared>,
    /// Becomes `current` once enough was heard to fill its delay.
    next: Option<Box<Tap>>,
    current: Box<Tap>,
    /// Still heard while `switch` goes from 0 to 1.
    previous: Option<Box<Tap>>,
    switch: f32,
    switch_step: f32,
    amounts: Vec<[f32; STEMS.len()]>,
    amount_step: f32,
    /// The channel that each side of each pair takes.
    sources: Vec<usize>,
    /// The side that each channel is given.
    sides: Vec<usize>,
    /// The latest block's result, for a second chain.
    out: Vec<Vec<f32>>,
    /// Frames of a chain's warm-up and fade.
    overlap: (usize, usize),
}

impl State {
    /// Nothing is done and the audio is not touched.
    fn is_bypassed(&self) -> bool {
        self.current.input.is_none() && self.previous.is_none() && self.next.is_none()
    }

    /// Calls `f` once for each ring that is in use.
    fn for_each_input(&self, mut f: impl FnMut(&Ring)) {
        let taps = [
            Some(&self.current),
            self.previous.as_ref(),
            self.next.as_ref(),
        ];
        let inputs = taps.map(|tap| tap.and_then(|tap| tap.input.as_ref()));
        for (i, input) in inputs.iter().enumerate() {
            if let Some(input) = input
                && !inputs[..i]
                    .iter()
                    .flatten()
                    .any(|other| Arc::ptr_eq(other, input))
            {
                f(input);
            }
        }
    }

    fn play(&mut self, channels: &mut [&mut [f32]], frames: usize) {
        for first in (0..frames).step_by(LONGEST_PART) {
            self.part(channels, first, (frames - first).min(LONGEST_PART));
        }
        self.clock += frames as u64;
        if !self.is_bypassed() && frames <= LONGEST_BLOCK {
            for (out, channel) in self.out.iter_mut().zip(channels.iter()) {
                out[..frames].copy_from_slice(channel);
            }
        }
    }

    fn part(&mut self, channels: &mut [&mut [f32]], first: usize, frames: usize) {
        if self.taps.can_retire()
            && let Some(next) = self.taps.try_recv()
        {
            let unused = self.next.replace(next);
            self.taps.retire_with(|| unused);
        }
        if self.is_bypassed() {
            return;
        }
        self.for_each_input(|input| {
            input.write(frames, |frame, side| {
                channels[self.sources[side]][first + frame]
            });
        });
        if self.previous.is_none()
            && let Some(next) = self.next.take_if(|next| next.is_filled(frames))
        {
            self.shared.delay.store(next.delay, Ordering::Relaxed);
            self.previous = Some(std::mem::replace(&mut self.current, next));
            self.switch = 0.0;
        }
        self.current.wake_if_due();
        if let Some(next) = &mut self.next {
            next.wake_if_due();
        }

        let available = self.current.available();
        let old_available = self.previous.as_ref().map_or((0, 0), |tap| tap.available());
        for frame in 0..frames {
            for (amounts, targets) in self.amounts.iter_mut().zip(&self.shared.amounts) {
                for (amount, target) in amounts.iter_mut().zip(targets) {
                    *amount += (load(target) - *amount).clamp(-self.amount_step, self.amount_step);
                }
            }
            let back = (frames - frame) as u64;
            let new = self.current.frame(back, available);
            let old = self
                .previous
                .as_mut()
                .map(|tap| tap.frame(back, old_available));
            if old.is_some() {
                self.switch = (self.switch + self.switch_step).min(1.0);
            }
            for ((channel, &side), amounts) in
                channels.iter_mut().zip(&self.sides).zip(&self.amounts)
            {
                let live = channel[first + frame];
                let mut out = new.sample(side, live, amounts);
                if let Some(old) = &old {
                    let old = old.sample(side, live, amounts);
                    out = old + self.switch * (out - old);
                }
                channel[first + frame] = out;
            }
        }

        let current = &mut *self.current;
        if current.full {
            let played = current.input.as_ref().map_or(0, |input| input.end()) - current.delay;
            let slack = available.1 as i64 - played as i64;
            self.shared.slack.fetch_min(slack, Ordering::Relaxed);
            if current.gain < 1.0 {
                self.shared.late.fetch_add(1, Ordering::Relaxed);
            }
        }
        current.full = current.gain >= 1.0;
        if self.switch >= 1.0 && self.previous.is_some() {
            self.taps.retire_with(|| self.previous.take());
            if self.previous.is_none()
                && let Tap {
                    input: None,
                    wake: Some(wake),
                    ..
                } = &*self.current
            {
                wake.wake();
            }
        }
    }

    /// Gives a second chain the block that the first has just played, and
    /// fades from the first one's input to its own.
    fn follow(&mut self, channels: &mut [&mut [f32]], frames: usize, passed: usize) {
        let (warmup, fade) = self.overlap;
        if passed + frames > warmup {
            self.for_each_input(|input| {
                input.change_last(frames, |frame, side, old| {
                    let t = (passed + frame).saturating_sub(warmup) as f32 / fade as f32;
                    old + (channels[self.sources[side]][frame] - old) * t.min(1.0)
                });
            });
        }
        // Until something is delayed, each chain plays what it was given.
        let undelayed = self.current.input.is_none() && self.previous.is_none();
        if !undelayed && frames <= LONGEST_BLOCK {
            for (channel, out) in channels.iter_mut().zip(&self.out) {
                channel.copy_from_slice(&out[..frames]);
            }
        }
    }
}

/// The state, which two chains share while one replaces the other. Only the
/// audio thread uses it, one chain after the other, so `busy` never makes
/// anyone wait; it keeps a wrong use from being undefined.
struct Core {
    busy: AtomicBool,
    state: UnsafeCell<State>,
}

// SAFETY: `state` is only reached through `Core::with`, which lets one thread
// in at a time.
unsafe impl Sync for Core {}

impl Core {
    fn with(&self, f: impl FnOnce(&mut State)) {
        if !self.busy.swap(true, Ordering::Acquire) {
            // SAFETY: `busy` was false, so nobody else has a reference.
            f(unsafe { &mut *self.state.get() });
            self.busy.store(false, Ordering::Release);
        }
    }
}

/// The audio thread's part. `process` never allocates, locks or logs, and its
/// only system call is one `write` to an `eventfd` per hop.
pub struct StemProcessor {
    core: Arc<Core>,
    shared: Arc<Shared>,
    /// Position in the stream and frames since a chain began to replace
    /// another one that is still running.
    overlap: Option<(u64, usize)>,
}

impl StemProcessor {
    /// Plays the original as it comes until the link is given to a worker.
    pub fn new(format: StreamFormat, channels: usize, pairs: &[Pair]) -> (Self, Link) {
        assert_eq!(format.pairs, pairs.len(), "one pass per pair");
        let sources = pairs.as_flattened().to_vec();
        let side = |channel| sources.iter().position(|source| *source == channel);
        let sides = (0..channels).map(|channel| side(channel).expect("every channel is in a pair"));
        let shared = Arc::new(Shared {
            amounts: (0..channels).map(|_| Default::default()).collect(),
            delay: AtomicU64::new(0),
            late: AtomicU64::new(0),
            slack: AtomicI64::new(i64::MAX),
        });
        let (sender, taps) = handover();
        let frames = |seconds: f64| (f64::from(format.rate) * seconds) as usize;
        let state = State {
            clock: 0,
            taps,
            shared: shared.clone(),
            next: None,
            current: Box::new(Tap::bypass(None)),
            previous: None,
            switch: 1.0,
            switch_step: 1.0 / (SWITCH_S * format.rate as f32),
            amounts: vec![[0.0; STEMS.len()]; channels],
            amount_step: 1.0 / (AMOUNT_RAMP_S * format.rate as f32),
            sides: sides.collect(),
            sources,
            out: vec![vec![0.0; LONGEST_BLOCK]; channels],
            overlap: (
                frames(REORDER_WARMUP_SECONDS),
                frames(REORDER_FADE_SECONDS).max(1),
            ),
        };
        let processor = Self {
            core: Arc::new(Core {
                busy: AtomicBool::new(false),
                state: UnsafeCell::new(state),
            }),
            shared: shared.clone(),
            overlap: None,
        };
        let link = Link {
            format,
            taps: sender,
            shared,
            input: None,
        };
        (processor, link)
    }

    /// Another processor of the same stream, for a chain that replaces this
    /// one's.
    pub fn sibling(&self) -> Self {
        Self {
            core: self.core.clone(),
            shared: self.shared.clone(),
            overlap: None,
        }
    }

    /// The delay in frames. It changes when new settings take effect.
    pub fn delay(&self) -> usize {
        self.shared.delay.load(Ordering::Relaxed) as usize
    }

    /// Announces that the chain of a sibling runs before this one for a while.
    pub fn begin_overlap(&mut self) {
        self.core
            .with(|state| self.overlap = Some((state.clock, 0)));
    }

    /// Replaces the audio of all channels, which have the same length.
    pub fn process(&mut self, channels: &mut [&mut [f32]]) {
        let frames = channels.first().map_or(0, |channel| channel.len());
        self.core.with(|state| match &mut self.overlap {
            Some((position, passed)) if state.clock >= *position + frames as u64 => {
                state.follow(channels, frames, *passed);
                *position += frames as u64;
                *passed += frames;
            }
            overlap => {
                *overlap = None;
                state.play(channels, frames);
            }
        });
    }
}
