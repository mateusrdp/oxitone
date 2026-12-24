//! The audio thread's side: copies what passes into the ring of the take that
//! is being recorded, and leaves the audio as it is.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use oxitone_core::processor::{REORDER_FADE_SECONDS, REORDER_WARMUP_SECONDS};
use oxitone_core::ring::{Ring, load};
use oxitone_core::wake::Wake;
use oxitone_core::{ChannelLayout, Processor, StateReceiver};

use crate::channels::Mapping;

/// How long the disk may stall before audio is lost.
const BUFFER_S: u32 = 4;
/// How often the worker is woken, per second of audio.
const WAKES_PER_S: u32 = 4;
/// The largest block that PipeWire asks for.
const LONGEST_BLOCK: usize = 8192;

/// One recording in one format, shared by the audio thread and its worker.
pub(crate) struct Take {
    pub rate: u32,
    ring: Ring,
    wake: Wake,
    /// Up to here the audio does not change any more: a chain that fades in
    /// still changes the block that the chain before it wrote.
    settled: AtomicU64,
    stopped: AtomicBool,
}

impl Take {
    pub fn new(rate: u32, channels: usize) -> std::io::Result<Self> {
        Ok(Self {
            rate,
            ring: Ring::new(channels, (rate * BUFFER_S) as usize, 0),
            wake: Wake::new()?,
            settled: AtomicU64::new(0),
            stopped: AtomicBool::new(false),
        })
    }

    /// Ends the recording with what was heard so far.
    pub fn stop(&self) {
        self.stopped.store(true, Ordering::Release);
        self.wake.wake();
    }

    /// Blocks until there is more to write or the recording ended. Returns the
    /// position up to which it can be read, and whether that is the end.
    pub fn wait(&self) -> (u64, bool) {
        self.wake.wait();
        match self.stopped.load(Ordering::Acquire) {
            true => (self.ring.end(), true),
            false => (self.settled.load(Ordering::Acquire), false),
        }
    }

    /// Replaces `out` with `frames` frames from `position` on. Returns whether
    /// they were still there; if not, `out` is silent.
    pub fn read(
        &self,
        position: u64,
        frames: usize,
        mapping: &Mapping,
        out: &mut Vec<f32>,
    ) -> bool {
        out.clear();
        for frame in 0..frames as u64 {
            let samples = self.ring.frame(position + frame);
            mapping.push_frame(out, |channel| load(&samples[channel]));
        }
        let is_intact = self.ring.is_intact(position, LONGEST_BLOCK);
        if !is_intact {
            out.fill(0.0);
        }
        is_intact
    }

    fn write(&self, buffers: &[&mut [f32]], frames: usize) {
        let first = self.ring.end();
        self.settled.store(first, Ordering::Release);
        self.ring
            .write(frames, |frame, channel| buffers[channel][frame]);
        let period = u64::from(self.rate / WAKES_PER_S).max(1);
        if first / period != (first + frames as u64) / period {
            self.wake.wake();
        }
    }
}

/// What a chain's processor records into, if anything.
pub(crate) type Slot = Option<Arc<Take>>;

/// The chain that this one replaces still runs ahead of it, and records.
struct Overlap {
    /// End of the ring after this chain's last block.
    end: u64,
    passed: usize,
}

/// `process` never allocates, locks or logs. Its only system call is one
/// `write` to an `eventfd` a few times per second of a recording.
pub(crate) struct RecorderProcessor {
    slot: Box<Slot>,
    updates: StateReceiver<Slot>,
    overlap: Option<Overlap>,
    warmup: usize,
    fade: usize,
}

impl RecorderProcessor {
    pub fn new(slot: Slot, updates: StateReceiver<Slot>, rate: f64) -> Self {
        Self {
            slot: Box::new(slot),
            updates,
            overlap: None,
            warmup: (rate * REORDER_WARMUP_SECONDS) as usize,
            fade: ((rate * REORDER_FADE_SECONDS) as usize).max(1),
        }
    }
}

impl Processor for RecorderProcessor {
    fn prepare(&mut self, _sample_rate: f64, _max_frames: usize, _layout: &ChannelLayout) {}

    fn begin_overlap(&mut self) {
        self.overlap = self.slot.as_ref().as_ref().map(|take| Overlap {
            end: take.ring.end(),
            passed: 0,
        });
    }

    fn process(&mut self, buffers: &mut [&mut [f32]]) {
        self.updates.swap_latest(&mut self.slot);
        let Some(take) = self.slot.as_ref() else {
            return;
        };
        let frames = buffers.first().map_or(0, |buffer| buffer.len());
        // The chain before this one has recorded the block, as long as it runs.
        let overlap = self
            .overlap
            .take_if(|overlap| take.ring.end() == overlap.end + frames as u64);
        let Some(Overlap { end, passed }) = overlap else {
            self.overlap = None;
            take.write(buffers, frames);
            return;
        };
        if passed + frames > self.warmup {
            // The same fade as the one that is heard.
            take.ring.change_last(frames, |frame, channel, old| {
                let faded = (passed + frame).saturating_sub(self.warmup) as f32 / self.fade as f32;
                old + (buffers[channel][frame] - old) * faded.min(1.0)
            });
        }
        self.overlap = Some(Overlap {
            end: end + frames as u64,
            passed: passed + frames,
        });
    }
}
