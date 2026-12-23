//! Lock-free hand-over of owned state to the audio thread.
//!
//! The control side publishes boxed state into a single-slot mailbox. A newer
//! state replaces one the audio thread has not taken yet, and the replaced
//! one is freed on the control side, so updates never pile up while the
//! audio thread is idle (a suspended device runs no process callbacks) and
//! sending never fails. The audio thread hands the state it replaces back
//! through a single-producer single-consumer ring, so nothing is freed on
//! the audio thread. No thread ever waits.

use std::ptr;
use std::sync::Arc;
use std::sync::atomic::{AtomicPtr, Ordering};

use rtrb::{Consumer, Producer, RingBuffer};

/// Retired states waiting to be freed. The control side empties the ring on
/// every send, and the audio thread adopts at most one state per send, so a
/// few slots always suffice; if it were ever full the audio thread would
/// simply keep its current state until the next send.
const RETURN_CAPACITY: usize = 4;

/// Creates a connected sender (control side) and receiver (audio side).
pub fn handover<T: Send>() -> (StateSender<T>, StateReceiver<T>) {
    let slot = Arc::new(Slot {
        ptr: AtomicPtr::new(ptr::null_mut()),
    });
    let (retire, retired) = RingBuffer::new(RETURN_CAPACITY);
    (
        StateSender {
            slot: slot.clone(),
            retired,
        },
        StateReceiver { slot, retire },
    )
}

/// The mailbox: null, or a pointer obtained from `Box::into_raw` that only
/// the side which swaps it out may turn back into a box.
struct Slot<T> {
    ptr: AtomicPtr<T>,
}

impl<T> Slot<T> {
    fn swap(&self, new: *mut T, order: Ordering) -> Option<Box<T>> {
        let old = self.ptr.swap(new, order);
        // SAFETY: every non-null pointer in the slot came from
        // `Box::into_raw`, and the atomic swap transfers it to exactly one
        // owner.
        (!old.is_null()).then(|| unsafe { Box::from_raw(old) })
    }
}

impl<T> Drop for Slot<T> {
    fn drop(&mut self) {
        drop(self.swap(ptr::null_mut(), Ordering::Acquire));
    }
}

/// Control-side end.
pub struct StateSender<T> {
    slot: Arc<Slot<T>>,
    retired: Consumer<Box<T>>,
}

impl<T: Send> StateSender<T> {
    /// Publishes new state, replacing (and freeing) any state the audio
    /// thread has not taken yet.
    pub fn send(&mut self, state: Box<T>) {
        self.collect();
        let unread = self.slot.swap(Box::into_raw(state), Ordering::AcqRel);
        drop(unread);
    }

    /// Number of handed-back states not yet freed.
    #[cfg(test)]
    pub(crate) fn retired_count(&self) -> usize {
        self.retired.slots()
    }

    /// Frees all state the audio thread has handed back.
    pub fn collect(&mut self) {
        while let Ok(old) = self.retired.pop() {
            drop(old);
        }
    }
}

/// Audio-side end. All methods are wait-free and never allocate or free.
pub struct StateReceiver<T> {
    slot: Arc<Slot<T>>,
    retire: Producer<Box<T>>,
}

impl<T: Send> StateReceiver<T> {
    /// Whether a state can be handed back right now. Take new state only
    /// when this holds, so the state it replaces never has to be dropped.
    pub fn can_retire(&self) -> bool {
        self.retire.slots() > 0
    }

    /// Takes the latest published state, if any.
    pub fn try_recv(&mut self) -> Option<Box<T>> {
        self.slot.swap(ptr::null_mut(), Ordering::Acquire)
    }

    /// Hands state back to the control side, calling `take` only when there
    /// is room in the return ring, so retired state is never dropped here.
    pub fn retire_with(&mut self, take: impl FnOnce() -> Option<Box<T>>) {
        if self.can_retire() {
            if let Some(state) = take() {
                self.retire
                    .push(state)
                    .unwrap_or_else(|_| unreachable!("free slot checked; single producer"));
            }
        }
    }

    /// Replaces `current` with the latest published state after `inherit`
    /// has carried what must live on from the old one (second argument) to
    /// the new. The old state goes back to the control side to be freed.
    pub fn take_over(&mut self, current: &mut T, inherit: impl FnOnce(&mut T, &mut T)) {
        if !self.can_retire() {
            return;
        }
        if let Some(mut next) = self.try_recv() {
            inherit(&mut next, current);
            std::mem::swap(current, &mut next);
            self.retire_with(|| Some(next));
        }
    }

    /// Replaces `current` with the latest published state, retiring the old
    /// one. Returns whether anything was replaced.
    pub fn swap_latest(&mut self, current: &mut Box<T>) -> bool {
        if !self.can_retire() {
            return false;
        }
        let Some(next) = self.try_recv() else {
            return false;
        };
        let old = std::mem::replace(current, next);
        self.retire_with(|| Some(old));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    /// Counts drops, to check where and whether states are freed.
    struct Tracked(u32, Arc<AtomicUsize>);

    impl Drop for Tracked {
        fn drop(&mut self) {
            self.1.fetch_add(1, Ordering::Relaxed);
        }
    }

    #[test]
    fn latest_state_wins_and_unread_states_are_freed_by_sender() {
        let drops = Arc::new(AtomicUsize::new(0));
        let (mut tx, mut rx) = handover::<Tracked>();
        for i in 1..=10 {
            tx.send(Box::new(Tracked(i, drops.clone())));
        }
        // Nine states were superseded before the receiver ran.
        assert_eq!(drops.load(Ordering::Relaxed), 9);
        let mut current = Box::new(Tracked(0, drops.clone()));
        assert!(rx.swap_latest(&mut current));
        assert_eq!(current.0, 10);
        assert!(!rx.swap_latest(&mut current));
        // The replaced state waits in the return ring, not freed yet.
        assert_eq!(drops.load(Ordering::Relaxed), 9);
        tx.collect();
        assert_eq!(drops.load(Ordering::Relaxed), 10);
    }

    #[test]
    fn full_return_ring_defers_adoption() {
        let (mut tx, mut rx) = handover::<u32>();
        let mut current = Box::new(0);
        for i in 1..=RETURN_CAPACITY as u32 {
            // Fill the ring without letting the sender collect.
            rx.slot.swap(Box::into_raw(Box::new(i)), Ordering::AcqRel);
            assert!(rx.swap_latest(&mut current));
        }
        tx.send(Box::new(99));
        // `send` collected the ring first, so the update is adopted.
        assert!(rx.swap_latest(&mut current));
        assert_eq!(*current, 99);
    }

    #[test]
    fn pending_state_is_freed_with_the_channel() {
        let drops = Arc::new(AtomicUsize::new(0));
        let (mut tx, rx) = handover::<Tracked>();
        tx.send(Box::new(Tracked(1, drops.clone())));
        drop(tx);
        drop(rx);
        assert_eq!(drops.load(Ordering::Relaxed), 1);
    }
}
