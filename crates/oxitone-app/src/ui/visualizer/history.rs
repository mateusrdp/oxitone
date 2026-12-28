//! The waveform of the last seconds, as the lowest and highest sample of each
//! short stretch.

/// Seconds that the view is wide.
const SECONDS: f64 = 8.0;
/// Stretches across the view: more than most windows have pixels.
const SHOWN: u64 = 4096;
/// Stretches kept: those on show and a column more on each side.
const KEPT: usize = 2 * SHOWN as usize;

/// Lowest and highest sample; empty if the low end is above the high one.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Extent {
    pub low: f32,
    pub high: f32,
}

impl Default for Extent {
    fn default() -> Self {
        Extent {
            low: f32::INFINITY,
            high: f32::NEG_INFINITY,
        }
    }
}

impl Extent {
    pub fn include(&mut self, sample: f32) {
        self.low = self.low.min(sample);
        self.high = self.high.max(sample);
    }

    pub fn merge(&mut self, other: Extent) {
        self.low = self.low.min(other.low);
        self.high = self.high.max(other.high);
    }

    pub fn is_empty(self) -> bool {
        self.low > self.high
    }

    /// The greatest magnitude, 0 if empty.
    pub fn peak(self) -> f32 {
        self.high.max(-self.low).max(0.0)
    }
}

pub struct History {
    stretches: Box<[Extent]>,
    /// Stretches completed so far; the next one is being filled.
    completed: u64,
    frames_per_stretch: u64,
    /// Frames in the stretch being filled.
    filled: u64,
}

impl History {
    pub fn new(sample_rate: f64) -> Self {
        History {
            stretches: vec![Extent::default(); KEPT].into(),
            completed: 0,
            frames_per_stretch: (SECONDS * sample_rate / SHOWN as f64).round().max(1.0) as u64,
            filled: 0,
        }
    }

    /// Appends one frame.
    pub fn push(&mut self, frame: Extent) {
        self.stretches[self.completed as usize % KEPT].merge(frame);
        self.filled += 1;
        if self.filled == self.frames_per_stretch {
            self.start_next();
        }
    }

    /// Leaves out `frames` frames that nobody knows.
    pub fn skip(&mut self, frames: u64) {
        let filled = self.filled + frames;
        // More than it keeps would only be overwritten again.
        for _ in 0..(filled / self.frames_per_stretch).min(KEPT as u64) {
            self.start_next();
        }
        self.filled = filled % self.frames_per_stretch;
    }

    fn start_next(&mut self) {
        self.completed += 1;
        self.filled = 0;
        self.stretches[self.completed as usize % KEPT] = Extent::default();
    }

    /// The view as `width` columns, the newest last. A column always covers
    /// the same stretches while it moves, so the waveform does not flicker.
    pub fn columns(&self, width: usize) -> impl Iterator<Item = Extent> + '_ {
        let per_column = SHOWN as f64 / width as f64;
        let start = move |column: u64| (column as f64 * per_column) as u64;
        // The last column whose stretches are all complete.
        let end = (self.completed as f64 / per_column) as u64;
        (0..width as u64).map(move |x| {
            let Some(column) = (end + x).checked_sub(width as u64) else {
                return Extent::default();
            };
            let first = start(column);
            let mut extent = Extent::default();
            for stretch in first..start(column + 1).max(first + 1) {
                extent.merge(self.stretches[stretch as usize % KEPT]);
            }
            extent
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: f64 = 48_000.0;

    fn sample(value: f32) -> Extent {
        Extent {
            low: value,
            high: value,
        }
    }

    #[test]
    fn a_click_moves_from_the_right_edge_to_the_left() {
        for width in [300, 1180, 3840, 5000] {
            let mut history = History::new(RATE);
            let position = |history: &History| {
                let mut columns = history.columns(width);
                columns.position(|extent| extent.high == 1.0)
            };
            history.push(sample(1.0));
            assert_eq!(position(&history), None, "not complete yet");
            for _ in 0..RATE as usize / 20 {
                history.push(sample(0.0));
            }
            assert!(position(&history).unwrap() > width * 98 / 100);
            for _ in 0..4 * RATE as usize {
                history.push(sample(0.0));
            }
            assert!(position(&history).unwrap().abs_diff(width / 2) < width / 50);
            for _ in 0..4 * RATE as usize {
                history.push(sample(0.0));
            }
            assert_eq!(position(&history), None);
        }
    }

    #[test]
    fn what_was_skipped_is_empty() {
        let mut history = History::new(RATE);
        let second = RATE as usize;
        (0..second).for_each(|_| history.push(sample(0.5)));
        history.skip(2 * second as u64);
        (0..second).for_each(|_| history.push(sample(0.5)));
        let empty = history.columns(800).filter(|extent| extent.is_empty());
        // 4 of 8 s from before the start, and 2 s that were left out.
        assert!(empty.count().abs_diff(600) <= 3);
        history.skip(1 << 40);
        assert!(history.columns(800).all(Extent::is_empty));
    }
}
