//! How long the engine's passes take, and the shortest hop that allows. Kept by
//! the worker for each stream.

use std::collections::VecDeque;
use std::time::Duration;

use crate::settings::PASS_SHARE;

/// The latest pass times, and the hop they allow.
#[derive(Default)]
pub struct PassTimes(VecDeque<Duration>);

impl PassTimes {
    /// About a minute of hops. The 99th percentile of fewer than 100 passes is
    /// the slowest.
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
        let mut sorted: Vec<_> = self.0.iter().copied().collect();
        sorted.sort();
        let rank = (sorted.len() as f64 * share).ceil() as usize;
        sorted.get(rank.max(1) - 1).copied().unwrap_or_default()
    }

    /// The shortest hop whose 99th percentile pass stays below [`PASS_SHARE`].
    pub fn shortest_hop_s(&self) -> f64 {
        self.percentile(0.99).as_secs_f64() / PASS_SHARE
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
}
