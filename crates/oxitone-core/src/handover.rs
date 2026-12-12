//! Lock-free hand-over of owned state to the audio thread.
//!
//! The control side sends boxed state through one single-producer
//! single-consumer ring; the audio thread returns the state it replaces
//! through a second ring, so nothing is ever dropped (deallocated) on the
//! audio thread. The control side frees returned state whenever it next
//! sends or explicitly collects; no thread ever waits.

use rtrb::{Consumer, Producer, RingBuffer};

/// Pending updates; the latest one wins quickly, so a small queue suffices.
const CAPACITY: usize = 4;

/// Creates a connected sender (control side) and receiver (audio side).
pub fn handover<T: Send>() -> (StateSender<T>, StateReceiver<T>) {
    // The return ring holds every state that can be in flight at once (all
    // queued updates plus the one being replaced), so the audio thread can
    // always retire without dropping.
    let (to_rt, from_control) = RingBuffer::new(CAPACITY);
    let (to_control, from_rt) = RingBuffer::new(CAPACITY + 1);
    (
        StateSender {
            to_rt,
            retired: from_rt,
        },
        StateReceiver {
            from_control,
            retire: to_control,
        },
    )
}

/// Control-side end.
pub struct StateSender<T> {
    to_rt: Producer<Box<T>>,
    retired: Consumer<Box<T>>,
}

impl<T: Send> StateSender<T> {
    /// Queues new state for the audio thread. Returns it unchanged if the
    /// queue is full (the audio thread has not run for a while).
    pub fn send(&mut self, state: Box<T>) -> Result<(), Box<T>> {
        self.collect();
        self.to_rt.push(state).map_err(|rtrb::PushError::Full(s)| s)
    }

    /// Drops all state the audio thread has handed back.
    pub fn collect(&mut self) {
        while let Ok(old) = self.retired.pop() {
            drop(old);
        }
    }
}

/// Audio-side end. All methods are wait-free and never allocate or free.
pub struct StateReceiver<T> {
    from_control: Consumer<Box<T>>,
    retire: Producer<Box<T>>,
}

impl<T: Send> StateReceiver<T> {
    /// Takes the next queued state, if any.
    pub fn try_recv(&mut self) -> Option<Box<T>> {
        self.from_control.pop().ok()
    }

    /// Hands state back to the control side, calling `take` only when there
    /// is room in the return queue, so retired state is never dropped here.
    pub fn retire_with(&mut self, take: impl FnOnce() -> Option<Box<T>>) {
        if self.retire.slots() > 0 {
            if let Some(state) = take() {
                self.retire
                    .push(state)
                    .unwrap_or_else(|_| unreachable!("free slot checked; single producer"));
            }
        }
    }

    /// Replaces `current` with the most recent queued state, retiring every
    /// state it replaces. Returns whether anything was replaced.
    pub fn swap_latest(&mut self, current: &mut Box<T>) -> bool {
        let mut swapped = false;
        while self.retire.slots() > 0 {
            let Some(next) = self.try_recv() else { break };
            let old = std::mem::replace(current, next);
            self.retire_with(|| Some(old));
            swapped = true;
        }
        swapped
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_round_trips_without_dropping_on_receiver() {
        let (mut tx, mut rx) = handover::<u32>();
        let mut current = Box::new(0);
        tx.send(Box::new(1)).unwrap();
        tx.send(Box::new(2)).unwrap();
        assert!(rx.swap_latest(&mut current));
        assert_eq!(*current, 2);
        // Both replaced boxes (0 and 1) came back to the sender.
        assert_eq!(tx.retired.slots(), 2);
        tx.collect();
        assert_eq!(tx.retired.slots(), 0);
        assert!(!rx.swap_latest(&mut current));
    }

    #[test]
    fn full_queue_returns_state() {
        let (mut tx, _rx) = handover::<u32>();
        for i in 0..CAPACITY as u32 {
            tx.send(Box::new(i)).unwrap();
        }
        assert_eq!(tx.send(Box::new(99)).map_err(|b| *b), Err(99));
    }
}
