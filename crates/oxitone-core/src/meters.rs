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

/// The published values of one pipeline's plugins, by catalogue index.
pub struct Meters {
    slots: Box<[AtomicU32]>,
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
