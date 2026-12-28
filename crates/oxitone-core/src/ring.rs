//! Audio shared between the audio thread and a worker or the UI, addressed by its
//! absolute position in the stream.
//!
//! Unlike a queue it never fills up: the writer overwrites the oldest audio, so
//! neither side waits for the other, and a reader that fell behind finds out.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering, fence};

pub struct Ring {
    samples: Box<[AtomicU32]>,
    channels: usize,
    mask: u64,
    start: AtomicU64,
    end: AtomicU64,
}

impl Ring {
    /// Holds at least `frames`. The first frame written has position `start`.
    pub fn new(channels: usize, frames: usize, start: u64) -> Self {
        let frames = frames.next_power_of_two();
        Self {
            samples: (0..frames * channels).map(|_| AtomicU32::new(0)).collect(),
            channels,
            mask: frames as u64 - 1,
            start: AtomicU64::new(start),
            end: AtomicU64::new(start),
        }
    }

    /// Frames it holds, which is a power of two.
    pub fn capacity(&self) -> u64 {
        self.mask + 1
    }

    /// Position after the last frame written.
    pub fn end(&self) -> u64 {
        self.end.load(Ordering::Acquire)
    }

    /// Position of the first frame written.
    pub fn start(&self) -> u64 {
        self.start.load(Ordering::Acquire)
    }

    /// Appends `frames` frames. Only one thread may write.
    pub fn write(&self, frames: usize, sample: impl Fn(usize, usize) -> f32) {
        debug_assert!(frames as u64 <= self.capacity());
        let end = self.end.load(Ordering::Relaxed);
        // Orders the previous `end` before the overwritten samples, for `is_intact`.
        fence(Ordering::Release);
        for frame in 0..frames {
            for (channel, slot) in self.frame(end + frame as u64).iter().enumerate() {
                slot.store(sample(frame, channel).to_bits(), Ordering::Relaxed);
            }
        }
        self.end.store(end + frames as u64, Ordering::Release);
    }

    /// Appends silence, of any length. Only for the thread that writes.
    pub fn write_silence(&self, frames: u64) {
        // More than the ring holds would only be overwritten again.
        self.end
            .fetch_add(frames.saturating_sub(self.capacity()), Ordering::Release);
        self.write(frames.min(self.capacity()) as usize, |_, _| 0.0);
    }

    /// Changes the `frames` frames written last. Only for the thread that writes.
    pub fn change_last(&self, frames: usize, sample: impl Fn(usize, usize, f32) -> f32) {
        let first = self.end.load(Ordering::Relaxed) - frames as u64;
        for frame in 0..frames {
            for (channel, slot) in self.frame(first + frame as u64).iter().enumerate() {
                slot.store(
                    sample(frame, channel, load(slot)).to_bits(),
                    Ordering::Relaxed,
                );
            }
        }
    }

    /// Whether everything from `position` on was still there after reading it.
    /// `margin` is the most the writer appends at once.
    pub fn is_intact(&self, position: u64, margin: usize) -> bool {
        fence(Ordering::Acquire);
        self.end.load(Ordering::Relaxed) + margin as u64 <= position + self.capacity()
    }

    /// The samples at `position`, one per channel.
    pub fn frame(&self, position: u64) -> &[AtomicU32] {
        let first = (position & self.mask) as usize * self.channels;
        &self.samples[first..first + self.channels]
    }
}

/// A sample of a [`Ring::frame`].
pub fn load(sample: &AtomicU32) -> f32 {
    f32::from_bits(sample.load(Ordering::Relaxed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_latest_audio_and_tells_when_it_is_gone() {
        let ring = Ring::new(2, 8, 100);
        for block in 0..5 {
            ring.write(4, |frame, channel| {
                (100 + block * 4 + frame) as f32 + channel as f32 * 0.5
            });
        }
        assert_eq!((ring.start(), ring.end()), (100, 120));
        for position in 112..120 {
            assert_eq!(load(&ring.frame(position)[0]), position as f32);
            assert_eq!(load(&ring.frame(position)[1]), position as f32 + 0.5);
        }
        ring.write_silence(1000);
        assert_eq!(ring.end(), 1120);
        assert!((1112..1120).all(|position| load(&ring.frame(position)[1]) == 0.0));
    }

    #[test]
    fn a_reader_finds_out_that_audio_was_overwritten() {
        let ring = Ring::new(2, 8, 100);
        for _ in 0..5 {
            ring.write(4, |_, _| 0.0);
        }
        assert!(ring.is_intact(112, 0));
        assert!(!ring.is_intact(111, 0));
        assert!(!ring.is_intact(112, 4));
    }
}
