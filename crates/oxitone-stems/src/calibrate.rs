//! How long the engine's passes take, and the shortest hop that allows. Kept by
//! the worker for each stream.

use std::collections::VecDeque;
use std::time::Duration;

use crate::settings::PASS_SHARE;

/// The latest pass times, and the hop they allow.
#[derive(Default)]
pub struct PassTimes(VecDeque<Duration>);

impl PassTimes {
    /// About a minute of hops.
    const KEPT: usize = 200;
    pub(crate) const ENOUGH: usize = 20;
    /// What a calibration waits for.
    pub(crate) const CALIBRATION: usize = 100;

    pub fn add(&mut self, time: Duration) {
        if self.0.len() == Self::KEPT {
            self.0.pop_front();
        }
        self.0.push_back(time);
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn percentile(&self, share: f64) -> Duration {
        self.ranked((self.0.len() as f64 * share).ceil() as usize)
    }

    /// The shortest hop whose 99th percentile pass stays below [`PASS_SHARE`].
    /// The slowest pass alone never decides, as it would among fewer than 100:
    /// single slow ones happen while the desktop is in use.
    pub fn shortest_hop_s(&self) -> f64 {
        let count = self.0.len();
        let rank = (count as f64 * 0.99).ceil() as usize;
        self.ranked(rank.min(count.saturating_sub(1))).as_secs_f64() / PASS_SHARE
    }

    /// The pass at a rank, counted from 1 for the fastest.
    fn ranked(&self, rank: usize) -> Duration {
        let mut sorted: Vec<_> = self.0.iter().copied().collect();
        sorted.sort();
        sorted.get(rank.max(1) - 1).copied().unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hop_follows_the_99th_percentile() {
        let mut times = PassTimes::default();
        for i in 0..100 {
            times.add(Duration::from_millis(if i == 7 { 900 } else { 70 }));
        }
        assert!((times.shortest_hop_s() - 0.1).abs() < 1e-9);
        times.add(Duration::from_millis(900));
        // Two slow passes of 101.
        assert!((times.shortest_hop_s() - 0.9 / 0.7).abs() < 1e-9);
    }

    /// The view called a hop too slow 5 s after a start because of one pass.
    #[test]
    fn one_slow_pass_does_not_decide_soon_after_a_start() {
        let mut times = PassTimes::default();
        assert_eq!(times.shortest_hop_s(), 0.0);
        times.add(Duration::from_millis(900));
        (1..PassTimes::ENOUGH).for_each(|_| times.add(Duration::from_millis(70)));
        assert!((times.shortest_hop_s() - 0.1).abs() < 1e-9);
        times.add(Duration::from_millis(800));
        assert!((times.shortest_hop_s() - 0.8 / 0.7).abs() < 1e-9);
    }
}
