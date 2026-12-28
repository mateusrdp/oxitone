//! What a pipeline sends out, for the visualizer to look at.
//!
//! One [`Scope`] belongs to a pipeline, like its `Meters`. The audio thread
//! copies each block into a [`Ring`] behind the last plugin, but only while
//! somebody watches. The UI reads the ring when it draws a frame, so nothing
//! wakes it and neither side waits for the other.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use crate::ring::Ring;

/// Frames kept. Must hold the longest block (8192) next to the audio of one
/// spectrum (16384 at 192 kHz) and what comes in while the UI is busy.
const FRAMES: usize = 1 << 16;

#[derive(Default)]
pub struct Scope {
    is_watched: AtomicBool,
    /// Replaced with every layout. The audio thread never takes this lock: its
    /// [`ScopeWriter`] has the ring.
    ring: Mutex<Option<Arc<Ring>>>,
}

impl std::fmt::Debug for Scope {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Scope(watched: {:?})", self.is_watched)
    }
}

impl Scope {
    /// Starts or stops the copying of audio.
    pub fn watch(&self, is_watched: bool) {
        self.is_watched.store(is_watched, Ordering::Relaxed);
    }

    /// The ring being written, with one channel per channel of the pipeline.
    /// Another one means that the audio starts anew.
    pub fn ring(&self) -> Option<Arc<Ring>> {
        self.ring
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Starts a new ring for `channels` channels. Allocates.
    pub fn writer(self: &Arc<Self>, channels: usize) -> ScopeWriter {
        let ring = Arc::new(Ring::new(channels, FRAMES, 0));
        *self.ring.lock().unwrap_or_else(PoisonError::into_inner) = Some(ring.clone());
        ScopeWriter {
            scope: self.clone(),
            ring,
        }
    }
}

/// The audio thread's side of a [`Scope`].
pub struct ScopeWriter {
    scope: Arc<Scope>,
    ring: Arc<Ring>,
}

impl ScopeWriter {
    /// Appends a block, if anybody watches. Safe on the audio thread.
    pub fn write(&self, channels: &[&mut [f32]]) {
        if self.scope.is_watched.load(Ordering::Relaxed) {
            let frames = channels.first().map_or(0, |channel| channel.len());
            self.ring
                .write(frames, |frame, channel| channels[channel][frame]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ring::load;

    #[test]
    fn audio_is_copied_only_while_it_is_watched() {
        let scope = Arc::new(Scope::default());
        assert!(scope.ring().is_none());
        let writer = scope.writer(2);
        let ring = scope.ring().unwrap();
        let (mut left, mut right) = ([0.25; 4], [-0.5; 4]);

        writer.write(&[&mut left, &mut right]);
        assert_eq!(ring.end(), 0);
        scope.watch(true);
        writer.write(&[&mut left, &mut right]);
        assert_eq!(ring.end(), 4);
        let frame = ring.frame(3);
        assert_eq!((load(&frame[0]), load(&frame[1])), (0.25, -0.5));
        scope.watch(false);
        writer.write(&[&mut left, &mut right]);
        assert_eq!(ring.end(), 4);
    }

    #[test]
    fn a_new_layout_gets_a_ring_of_its_own() {
        let scope = Arc::new(Scope::default());
        let _stereo = scope.writer(2);
        let first = scope.ring().unwrap();
        let _surround = scope.writer(6);
        let second = scope.ring().unwrap();
        assert!(!Arc::ptr_eq(&first, &second));
        assert_eq!(second.frame(0).len(), 6);
    }
}
