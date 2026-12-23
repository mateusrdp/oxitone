//! The graph's sample rate, from the audio thread to the main loop.

use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, RawFd};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

/// Wakes the main loop when a filter sees another rate. An `eventfd`: the
/// PipeWire loop waits for it like for any of its own descriptors, and one
/// serves both pipelines.
#[derive(Clone)]
pub struct RateSignal(Arc<File>);

impl RateSignal {
    pub fn new() -> io::Result<Self> {
        // SAFETY: plain system call; the descriptor is checked and then owned.
        let fd = unsafe { libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `fd` was just opened and has no other owner.
        Ok(Self(Arc::new(unsafe { File::from_raw_fd(fd) })))
    }

    /// One `write`, which never blocks. It can only fail when the counter is
    /// full, and then the loop has been woken anyway.
    fn raise(&self) {
        let _ = (&*self.0).write(&1u64.to_ne_bytes());
    }

    /// Resets the signal and returns how often it was raised. Read the rates
    /// after this, so that a later change raises it again.
    pub fn clear(&self) -> u64 {
        let mut count = [0; 8];
        match (&*self.0).read_exact(&mut count) {
            Ok(()) => u64::from_ne_bytes(count),
            Err(_) => 0,
        }
    }
}

impl AsRawFd for RateSignal {
    fn as_raw_fd(&self) -> RawFd {
        self.0.as_raw_fd()
    }
}

/// Sample rate of the graph as last seen by a filter's process callback.
pub struct GraphRate {
    rate: AtomicU32,
    changed: RateSignal,
}

impl GraphRate {
    pub fn new(changed: RateSignal) -> Self {
        GraphRate {
            rate: AtomicU32::new(0),
            changed,
        }
    }

    /// Called in every process cycle. Makes a system call only if the rate
    /// differs from the last one.
    pub fn observe(&self, rate: u32) {
        if self.rate.load(Ordering::Relaxed) != rate {
            self.rate.store(rate, Ordering::Release);
            self.changed.raise();
        }
    }

    /// `None` until the process callback has run.
    pub fn get(&self) -> Option<u32> {
        match self.rate.load(Ordering::Acquire) {
            0 => None,
            rate => Some(rate),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use pipewire::main_loop::MainLoopRc;
    use pipewire::spa::support::system::IoFlags;

    use super::*;

    #[test]
    fn only_a_change_raises_the_signal() {
        let signal = RateSignal::new().unwrap();
        let rate = GraphRate::new(signal.clone());
        assert_eq!((rate.get(), signal.clear()), (None, 0));
        for _ in 0..100 {
            rate.observe(48_000);
        }
        assert_eq!((rate.get(), signal.clear()), (Some(48_000), 1));
        for _ in 0..100 {
            rate.observe(48_000);
        }
        assert_eq!(signal.clear(), 0);
        rate.observe(96_000);
        rate.observe(48_000);
        assert_eq!((rate.get(), signal.clear()), (Some(48_000), 2));
    }

    /// No other event reaches the loop, so without the signal this hangs.
    #[test]
    fn a_change_on_another_thread_wakes_the_main_loop() {
        pipewire::init();
        let mainloop = MainLoopRc::new(None).unwrap();
        let signal = RateSignal::new().unwrap();
        let rates = [(); 2].map(|()| Arc::new(GraphRate::new(signal.clone())));
        let seen = Rc::new(RefCell::new(Vec::new()));
        let _source = {
            let (quit_loop, rates, seen) = (mainloop.clone(), rates.clone(), seen.clone());
            mainloop.loop_().add_io(signal, IoFlags::IN, move |signal| {
                signal.clear();
                let now = rates.each_ref().map(|r| r.get());
                seen.borrow_mut().push(now);
                if now == [Some(96_000), Some(44_100)] {
                    quit_loop.quit();
                }
            })
        };
        let audio = std::thread::spawn(move || {
            rates[0].observe(96_000);
            rates[1].observe(44_100);
        });
        mainloop.run();
        audio.join().unwrap();
        assert!(seen.borrow().len() <= 2);
    }
}
