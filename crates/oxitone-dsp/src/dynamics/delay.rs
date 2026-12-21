//! A delay line for the audio path of a lookahead processor: the detector
//! sees the signal now, the gain reaches the audio that many frames later.

/// Longest sample rate the delay is sized for.
pub const MAX_RATE: usize = 192_000;

/// Frames needed for `seconds` of delay at [`MAX_RATE`].
pub const fn frames_for(seconds_millis: usize) -> usize {
    (seconds_millis * MAX_RATE).div_ceil(1000)
}

/// One ring buffer per channel, all of one capacity, delaying every
/// channel by the same number of frames.
pub struct LookaheadDelay {
    /// `channels` rings of `capacity` frames each, one after the other.
    rings: Box<[f32]>,
    capacity: usize,
    channels: usize,
    write: usize,
    delay: usize,
}

impl LookaheadDelay {
    /// Room for delays up to `max_delay` frames on `channels` channels,
    /// allocated here and never again.
    pub fn new(channels: usize, max_delay: usize) -> Self {
        let capacity = max_delay + 1;
        LookaheadDelay {
            rings: vec![0.0; channels * capacity].into_boxed_slice(),
            capacity,
            channels,
            write: 0,
            delay: 0,
        }
    }

    pub fn max_delay(&self) -> usize {
        self.capacity - 1
    }

    pub fn delay(&self) -> usize {
        self.delay
    }

    /// Sets the delay in frames (limited to the largest). The audio jumps
    /// by the difference at that point, so the host changes it only where
    /// it hides the step: a latency change always comes with one.
    pub fn set_delay(&mut self, frames: usize) {
        self.delay = frames.min(self.max_delay());
    }

    /// Delays every channel in place. Without a delay it does nothing.
    pub fn process(&mut self, buffers: &mut [&mut [f32]]) {
        let frames = buffers.first().map_or(0, |b| b.len());
        self.process_range(buffers, 0, frames);
    }

    /// Delays frames `start..start + frames` of every channel in place; the
    /// ranges of successive calls must follow one another.
    pub fn process_range(&mut self, buffers: &mut [&mut [f32]], start: usize, frames: usize) {
        if self.delay == 0 || frames == 0 {
            return;
        }
        for (c, buffer) in buffers.iter_mut().take(self.channels).enumerate() {
            self.delay_channel(c, &mut buffer[start..start + frames]);
        }
        self.write = (self.write + frames) % self.capacity;
    }

    /// [`LookaheadDelay::process_range`] for the buffers at `members`, which
    /// take the lines in that order.
    pub fn process_channels(
        &mut self,
        buffers: &mut [&mut [f32]],
        members: &[usize],
        start: usize,
        frames: usize,
    ) {
        if self.delay == 0 || frames == 0 {
            return;
        }
        for (line, &c) in members.iter().take(self.channels).enumerate() {
            self.delay_channel(line, &mut buffers[c][start..start + frames]);
        }
        self.write = (self.write + frames) % self.capacity;
    }

    /// Runs `samples` through line `line`, without moving the write position.
    fn delay_channel(&mut self, line: usize, samples: &mut [f32]) {
        let cap = self.capacity;
        let ring = &mut self.rings[line * cap..(line + 1) * cap];
        let (mut r, mut w) = ((self.write + cap - self.delay) % cap, self.write);
        for sample in samples {
            ring[w] = std::mem::replace(sample, ring[r]);
            r += 1;
            w += 1;
            if r == cap {
                r = 0;
            }
            if w == cap {
                w = 0;
            }
        }
    }

    /// Fills the lines with silence.
    pub fn clear(&mut self) {
        self.rings.fill(0.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delays_by_exactly_the_set_frames_across_blocks() {
        let mut line = LookaheadDelay::new(2, 100);
        line.set_delay(7);
        let input: Vec<f32> = (1..=40).map(|i| i as f32).collect();
        let mut output = Vec::new();
        for block in input.chunks(9) {
            let mut a = block.to_vec();
            let mut b = block.iter().map(|v| -v).collect::<Vec<_>>();
            line.process(&mut [&mut a, &mut b]);
            assert!(a.iter().zip(&b).all(|(x, y)| *x == -*y));
            output.extend(a);
        }
        assert_eq!(output[..7], [0.0; 7]);
        assert_eq!(output[7..], input[..33]);
    }

    #[test]
    fn a_block_longer_than_the_delay_is_delayed_correctly() {
        let mut line = LookaheadDelay::new(1, 4);
        line.set_delay(3);
        let mut data: Vec<f32> = (1..=10).map(|i| i as f32).collect();
        line.process(&mut [&mut data]);
        assert_eq!(data, [0.0, 0.0, 0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0]);
    }

    #[test]
    fn no_delay_leaves_audio_alone_and_the_largest_is_the_capacity() {
        let mut line = LookaheadDelay::new(1, 5);
        let mut data = [1.0f32, 2.0, 3.0];
        line.process(&mut [&mut data]);
        assert_eq!(data, [1.0, 2.0, 3.0]);
        line.set_delay(1000);
        assert_eq!(line.delay(), 5);
    }

    #[test]
    fn sized_for_the_largest_setting_at_192_khz() {
        // 10 ms at 192 kHz.
        assert_eq!(frames_for(10), 1920);
        let line = LookaheadDelay::new(8, frames_for(10));
        assert_eq!(line.max_delay(), 1920);
    }
}
