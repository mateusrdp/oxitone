use std::sync::Arc;
use std::sync::atomic::{AtomicI64, AtomicU32, AtomicU64, Ordering};

use oxitone_core::StateReceiver;

use crate::STEMS;
use crate::ring::{Ring, load};
use crate::settings::Timing;
use crate::wake::Wake;

/// How long a change of a removal amount takes.
const AMOUNT_RAMP_S: f32 = 0.02;
/// How long the change to new settings takes.
const SWITCH_S: f32 = 0.05;
/// More than this is processed in parts, so that no part crosses two hops.
const LONGEST_PART: usize = 1024;

/// What the audio thread tells the other threads.
pub(crate) struct Shared {
    /// Removal amounts as `f32` bits.
    pub amounts: [AtomicU32; STEMS.len()],
    pub delay: AtomicU64,
    pub late: AtomicU64,
    /// Least time in frames that finished stems were ahead of their use.
    pub slack: AtomicI64,
}

/// One set of settings as the audio thread sees it: a delay, and the stems that
/// are taken from the delayed original.
pub(crate) struct Tap {
    delay: u64,
    stems: Option<Arc<Ring>>,
    hop: u64,
    /// Input position at which the worker is woken next.
    next_wake: u64,
    /// 0 plays the original, 1 the original without the removed stems.
    gain: f32,
    step: f32,
    full: bool,
}

impl Tap {
    pub fn new(timing: &Timing, stems: Option<Arc<Ring>>, next_wake: u64) -> Self {
        Self {
            delay: timing.delay() as u64,
            stems,
            hop: timing.hop() as u64,
            next_wake,
            gain: 0.0,
            step: 1.0 / timing.late_fade as f32,
            full: false,
        }
    }

    fn available(&self) -> (u64, u64) {
        let stems = self.stems.as_ref();
        stems.map_or((0, 0), |stems| (stems.start(), stems.end()))
    }

    fn output(
        &mut self,
        input: &Ring,
        position: u64,
        (start, end): (u64, u64),
        amounts: &[f32; STEMS.len()],
    ) -> [f32; 2] {
        let position = position - self.delay;
        let original = input.frame(position);
        let mut out = [load(&original[0]), load(&original[1])];
        match &self.stems {
            Some(stems) if (start..end).contains(&position) => {
                // Fades out before the stems end, whether or not more arrive.
                let left = (end - position - 1) as f32 * self.step;
                self.gain = (self.gain + self.step).min(left).min(1.0);
                let stems = stems.frame(position).as_chunks::<2>().0;
                for (stem, amount) in stems.iter().zip(amounts) {
                    out[0] -= self.gain * amount * load(&stem[0]);
                    out[1] -= self.gain * amount * load(&stem[1]);
                }
            }
            _ => self.gain = 0.0,
        }
        out
    }
}

/// The audio thread's part. `process` never allocates, locks or logs, and its
/// only system call is one `write` to an `eventfd` per hop.
pub struct StemProcessor {
    input: Arc<Ring>,
    wake: Arc<Wake>,
    shared: Arc<Shared>,
    taps: StateReceiver<Tap>,
    current: Box<Tap>,
    /// Still heard while `switch` goes from 0 to 1.
    previous: Option<Box<Tap>>,
    switch: f32,
    switch_step: f32,
    amounts: [f32; STEMS.len()],
    amount_step: f32,
}

impl StemProcessor {
    pub(crate) fn new(
        input: Arc<Ring>,
        wake: Arc<Wake>,
        shared: Arc<Shared>,
        taps: StateReceiver<Tap>,
        timing: &Timing,
    ) -> Self {
        let rate = timing.rate as f32;
        Self {
            input,
            wake,
            amounts: std::array::from_fn(|i| load(&shared.amounts[i])),
            shared,
            taps,
            current: Box::new(Tap::new(timing, None, u64::MAX)),
            previous: None,
            switch: 1.0,
            switch_step: 1.0 / (SWITCH_S * rate),
            amount_step: 1.0 / (AMOUNT_RAMP_S * rate),
        }
    }

    /// The delay in frames. It changes when new settings take effect.
    pub fn delay(&self) -> usize {
        self.current.delay as usize
    }

    /// Replaces the audio of one or two channels of equal length.
    pub fn process(&mut self, channels: &mut [&mut [f32]]) {
        debug_assert!((1..=2).contains(&channels.len()));
        let frames = channels.first().map_or(0, |channel| channel.len());
        for first in (0..frames).step_by(LONGEST_PART) {
            self.part(channels, first, (frames - first).min(LONGEST_PART));
        }
    }

    fn part(&mut self, channels: &mut [&mut [f32]], first: usize, frames: usize) {
        let last = channels.len() - 1;
        let position = self.input.end();
        self.input.write(frames, |frame, channel| {
            channels[channel.min(last)][first + frame]
        });
        let end = position + frames as u64;

        if self.previous.is_none()
            && self.taps.can_retire()
            && let Some(next) = self.taps.try_recv()
        {
            self.shared.delay.store(next.delay, Ordering::Relaxed);
            self.previous = Some(std::mem::replace(&mut self.current, next));
            self.switch = 0.0;
        }

        let current = &mut *self.current;
        if current.next_wake <= end {
            // More than one hop is behind only just after a switch.
            let hops = (end - current.next_wake) / current.hop + 1;
            current.next_wake += hops * current.hop;
            self.wake.wake();
        }

        let available = current.available();
        let old_available = self.previous.as_ref().map_or((0, 0), |tap| tap.available());
        let targets: [f32; STEMS.len()] = std::array::from_fn(|i| load(&self.shared.amounts[i]));
        for frame in 0..frames {
            for (amount, target) in self.amounts.iter_mut().zip(targets) {
                *amount += (target - *amount).clamp(-self.amount_step, self.amount_step);
            }
            let position = position + frame as u64;
            let mut out = current.output(&self.input, position, available, &self.amounts);
            if let Some(previous) = &mut self.previous {
                let old = previous.output(&self.input, position, old_available, &self.amounts);
                self.switch = (self.switch + self.switch_step).min(1.0);
                for (out, old) in out.iter_mut().zip(old) {
                    *out = old + self.switch * (*out - old);
                }
            }
            for (channel, out) in channels.iter_mut().zip(out) {
                channel[first + frame] = out;
            }
        }

        if current.full {
            let slack = available.1 as i64 - (end - current.delay) as i64;
            self.shared.slack.fetch_min(slack, Ordering::Relaxed);
        }
        if current.full && current.gain < 1.0 {
            self.shared.late.fetch_add(1, Ordering::Relaxed);
        }
        current.full = current.gain >= 1.0;
        if self.switch >= 1.0 {
            self.taps.retire_with(|| self.previous.take());
        }
    }
}
