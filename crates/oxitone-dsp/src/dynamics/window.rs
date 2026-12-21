//! Sliding windows over the last values pushed, in fixed buffers: the
//! maximum (a monotonic deque) and the mean of a gain in dB. Both are O(1)
//! amortised per sample and allocate nothing after construction.

/// The largest of the last `window` values pushed.
///
/// The deque keeps only values that can still become the maximum: each one
/// is smaller than the one before it and newer. Pushing drops the smaller
/// values from the back, and the front leaves once it is `window` samples
/// old.
pub struct SlidingMax {
    values: Box<[f32]>,
    /// Sample number of each stored value; wraps, which the age
    /// computation tolerates.
    stamps: Box<[u32]>,
    head: usize,
    len: usize,
    now: u32,
    window: u32,
}

impl SlidingMax {
    /// A window that can grow to `capacity` samples; starts at 1 (each
    /// push returns itself).
    ///
    /// # Panics
    /// If `capacity` is zero.
    pub fn new(capacity: usize) -> Self {
        assert!(capacity > 0, "a window holds at least one sample");
        SlidingMax {
            values: vec![0.0; capacity].into_boxed_slice(),
            stamps: vec![0; capacity].into_boxed_slice(),
            head: 0,
            len: 0,
            now: 0,
            window: 1,
        }
    }

    pub fn capacity(&self) -> usize {
        self.values.len()
    }

    pub fn window(&self) -> usize {
        self.window as usize
    }

    /// Changes the window length (limited to the capacity), keeping the
    /// values already seen; a shorter window forgets the oldest at once.
    pub fn set_window(&mut self, window: usize) {
        self.window = window.clamp(1, self.capacity()) as u32;
        self.expire(self.now.wrapping_sub(1));
    }

    /// Drops the front values that are `window` samples or more older than
    /// the sample numbered `newest`.
    fn expire(&mut self, newest: u32) {
        while self.len > 0 && newest.wrapping_sub(self.stamps[self.head]) >= self.window {
            self.head = (self.head + 1) % self.capacity();
            self.len -= 1;
        }
    }

    /// Adds a value and returns the maximum of the last `window` values,
    /// this one included.
    #[inline]
    pub fn push(&mut self, value: f32) -> f32 {
        let cap = self.capacity();
        // Values not larger than the new one can never be the maximum again.
        while self.len > 0 {
            let back = (self.head + self.len - 1) % cap;
            if self.values[back] > value {
                break;
            }
            self.len -= 1;
        }
        // The deque is strictly decreasing and holds at most `window`
        // values, so there is room whenever the window fits the capacity.
        let tail = (self.head + self.len) % cap;
        self.values[tail] = value;
        self.stamps[tail] = self.now;
        self.len += 1;
        self.expire(self.now);
        self.now = self.now.wrapping_add(1);
        self.values[self.head]
    }

    /// Forgets every value.
    pub fn clear(&mut self) {
        self.head = 0;
        self.len = 0;
    }
}

/// Fixed-point steps per dB of [`MovingAverage`].
const STEPS_PER_DB: f32 = (1 << 20) as f32;

/// The mean of the last `window` gains in dB (zero or below).
///
/// The running sum is kept in integers: a float sum that adds and subtracts
/// for hours drifts, and would not return to exactly 0 dB. Values round
/// towards more reduction.
pub struct MovingAverage {
    values: Box<[i32]>,
    next: usize,
    sum: i64,
    scale: f32,
}

impl MovingAverage {
    /// A window of `window` values, all starting at 0 dB.
    ///
    /// # Panics
    /// If `window` is zero.
    pub fn new(window: usize) -> Self {
        assert!(window > 0, "a window holds at least one value");
        MovingAverage {
            values: vec![0; window].into_boxed_slice(),
            next: 0,
            sum: 0,
            scale: 1.0 / (window as f32 * STEPS_PER_DB),
        }
    }

    /// Whether every gain in the window is 0 dB.
    pub fn is_zero(&self) -> bool {
        // No value is positive, so a zero sum has only zeros.
        self.sum == 0
    }

    /// Adds a gain and returns the mean of the window, this one included.
    #[inline]
    pub fn push(&mut self, gain_db: f32) -> f32 {
        let value = (gain_db * STEPS_PER_DB).floor() as i32;
        self.sum += i64::from(value) - i64::from(self.values[self.next]);
        self.values[self.next] = value;
        self.next += 1;
        if self.next == self.values.len() {
            self.next = 0;
        }
        self.sum as f32 * self.scale
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn naive(history: &[f32], window: usize) -> f32 {
        history[history.len().saturating_sub(window)..]
            .iter()
            .fold(f32::MIN, |m, &v| m.max(v))
    }

    /// A deterministic sequence with rises, falls and repeats.
    fn sequence(n: usize) -> Vec<f32> {
        let mut state = 0x1234_5678u32;
        (0..n)
            .map(|_| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                ((state >> 16) % 50) as f32
            })
            .collect()
    }

    #[test]
    fn matches_a_brute_force_maximum_for_every_window() {
        let data = sequence(2000);
        for window in [1, 2, 3, 7, 64, 255] {
            let mut max = SlidingMax::new(256);
            max.set_window(window);
            let mut seen = Vec::new();
            for &v in &data {
                seen.push(v);
                assert_eq!(max.push(v), naive(&seen, window), "window {window}");
            }
        }
    }

    #[test]
    fn a_peak_leaves_exactly_when_the_window_passes_it() {
        let mut max = SlidingMax::new(8);
        max.set_window(4);
        let out: Vec<f32> = [1.0, 9.0, 2.0, 2.0, 2.0, 2.0, 2.0]
            .into_iter()
            .map(|v| max.push(v))
            .collect();
        assert_eq!(out, [1.0, 9.0, 9.0, 9.0, 9.0, 2.0, 2.0]);
    }

    #[test]
    fn changing_the_window_keeps_what_was_seen() {
        let data = sequence(300);
        let mut max = SlidingMax::new(64);
        max.set_window(64);
        let mut seen = Vec::new();
        for (i, &v) in data.iter().enumerate() {
            if i == 150 {
                max.set_window(10);
            }
            if i == 200 {
                max.set_window(40);
            }
            seen.push(v);
            let window = match i {
                0..150 => 64,
                150..200 => 10,
                _ => 40,
            };
            // Shrinking forgets at once; growing cannot recover what was
            // dropped, so the window is only full once it has refilled.
            if !(200..240).contains(&i) {
                assert_eq!(max.push(v), naive(&seen, window), "at {i}");
            } else {
                max.push(v);
            }
        }
    }

    #[test]
    fn counters_wrapping_around_are_harmless() {
        let mut max = SlidingMax::new(4);
        max.set_window(3);
        max.now = u32::MAX - 2;
        let out: Vec<f32> = [5.0, 1.0, 1.0, 1.0, 3.0]
            .into_iter()
            .map(|v| max.push(v))
            .collect();
        assert_eq!(out, [5.0, 5.0, 5.0, 1.0, 3.0]);
    }

    #[test]
    fn never_allocates_after_construction() {
        // The buffers are boxed slices: their length is fixed by `new`.
        let max = SlidingMax::new(16);
        assert_eq!(max.values.len(), 16);
        assert_eq!(max.stamps.len(), 16);
    }

    #[test]
    fn the_mean_follows_the_window_and_returns_to_exactly_zero() {
        let mut mean = MovingAverage::new(4);
        let out: Vec<f32> = [-4.0, -4.0, 0.0, 0.0, 0.0, 0.0, 0.0]
            .into_iter()
            .map(|v| mean.push(v))
            .collect();
        assert_eq!(out, [-1.0, -2.0, -2.0, -2.0, -1.0, 0.0, 0.0]);
        for i in 0..1_000_000 {
            mean.push(-((i % 97) as f32) * 0.123);
        }
        let last = (0..4).map(|_| mean.push(0.0)).last();
        assert_eq!(last, Some(0.0));
    }
}
