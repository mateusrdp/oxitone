//! Values that processors publish for the UI to show: levels, gain
//! reduction, loudness.
//!
//! One [`Meters`] belongs to a pipeline and holds a few `f32` slots per
//! plugin. A processor writes through a [`MeterWriter`]: one relaxed store
//! per value per quantum, no lock and no system call. The UI reads the
//! slots on frame ticks while a meter is on screen (D81). Because the slots
//! belong to the pipeline, not to a chain, they stay put when a chain is
//! rebuilt for a new rate or order.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

/// Values each plugin can publish.
pub const VALUES_PER_PLUGIN: usize = 4;

/// Channels per plugin whose levels are kept from one chain to the next.
/// Those beyond start as if nothing had been kept.
const KEPT_CHANNELS: usize = 64;

/// A channel's levels, under the key of its position; 0 for none.
#[derive(Default)]
struct Kept {
    key: AtomicU32,
    levels: [AtomicU32; 2],
}

/// The published values of one pipeline's plugins, by catalogue index.
pub struct Meters {
    slots: Box<[AtomicU32]>,
    kept: Box<[Kept]>,
}

impl std::fmt::Debug for Meters {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Meters({} slots)", self.slots.len())
    }
}

impl Meters {
    /// Slots for `plugins` plugins, all reading 0.
    pub fn new(plugins: usize) -> Arc<Self> {
        Arc::new(Meters {
            slots: (0..plugins * VALUES_PER_PLUGIN)
                .map(|_| AtomicU32::new(0.0f32.to_bits()))
                .collect(),
            kept: (0..plugins * KEPT_CHANNELS)
                .map(|_| Kept::default())
                .collect(),
        })
    }

    /// The writer for plugin `plugin`'s slots.
    pub fn writer(self: &Arc<Self>, plugin: usize) -> MeterWriter {
        MeterWriter {
            meters: self.clone(),
            base: plugin * VALUES_PER_PLUGIN,
        }
    }

    /// The last value plugin `plugin` published as `value`; 0 for slots
    /// that do not exist.
    pub fn read(&self, plugin: usize, value: usize) -> f32 {
        if value >= VALUES_PER_PLUGIN {
            return 0.0;
        }
        self.slots
            .get(plugin * VALUES_PER_PLUGIN + value)
            .map_or(0.0, |s| f32::from_bits(s.load(Ordering::Relaxed)))
    }
}

/// Write access to one plugin's slots, for its processor.
#[derive(Clone)]
pub struct MeterWriter {
    meters: Arc<Meters>,
    base: usize,
}

impl MeterWriter {
    /// A writer whose values nobody reads, for processors built outside a
    /// pipeline (tests, benchmarks).
    pub fn detached() -> Self {
        Meters::new(1).writer(0)
    }

    /// The value last published as slot `index` for this plugin, by this
    /// processor or one before it; 0 if none.
    pub fn last(&self, index: usize) -> f32 {
        self.meters.read(self.base / VALUES_PER_PLUGIN, index)
    }

    fn kept_channels(&self) -> &[Kept] {
        let start = self.base / VALUES_PER_PLUGIN * KEPT_CHANNELS;
        &self.meters.kept[start..start + KEPT_CHANNELS]
    }

    /// Keeps the two levels of channel `channel`, whose position has the key
    /// `key`, for the chain after this one. Safe on the audio thread.
    pub fn keep(&self, channel: usize, key: u32, levels: [f32; 2]) {
        if let Some(kept) = self.kept_channels().get(channel) {
            for (slot, level) in kept.levels.iter().zip(levels) {
                slot.store(level.to_bits(), Ordering::Relaxed);
            }
            kept.key.store(key, Ordering::Relaxed);
        }
    }

    /// The levels last kept for a position, by this processor or one before.
    pub fn kept(&self, key: u32) -> Option<[f32; 2]> {
        let kept = self
            .kept_channels()
            .iter()
            .find(|k| k.key.load(Ordering::Relaxed) == key)?;
        Some([0, 1].map(|i| f32::from_bits(kept.levels[i].load(Ordering::Relaxed))))
    }

    /// Publishes `value` as slot `index` (below [`VALUES_PER_PLUGIN`]; a
    /// larger index is ignored). Safe on the audio thread.
    #[inline]
    pub fn set(&self, index: usize, value: f32) {
        if index < VALUES_PER_PLUGIN {
            self.meters.slots[self.base + index].store(value.to_bits(), Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_writer_reaches_only_its_plugins_slots() {
        let meters = Meters::new(3);
        let (a, b) = (meters.writer(0), meters.writer(2));
        a.set(0, -12.5);
        a.set(3, 7.0);
        b.set(1, 2.5);
        b.set(VALUES_PER_PLUGIN, 99.0);
        assert_eq!(meters.read(0, 0), -12.5);
        assert_eq!(meters.read(0, 3), 7.0);
        assert_eq!(meters.read(2, 1), 2.5);
        assert_eq!(meters.read(1, 0), 0.0);
        assert_eq!(meters.read(5, 0), 0.0, "no such plugin");
        assert_eq!(meters.read(0, VALUES_PER_PLUGIN), 0.0, "no such value");
    }
}
