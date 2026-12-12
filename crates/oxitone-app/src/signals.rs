//! Process signals, handled synchronously with `sigwait`.
//!
//! The signals are blocked before any thread starts, so every thread
//! inherits the mask and only the waiting thread ever receives them; no
//! async handler and no polling are involved.

use std::io;
use std::mem::MaybeUninit;

const HANDLED: [libc::c_int; 4] = [libc::SIGINT, libc::SIGTERM, libc::SIGHUP, libc::SIGUSR1];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signal {
    /// SIGINT, SIGTERM or SIGHUP.
    Terminate(libc::c_int),
    /// SIGUSR1: re-read the state and the active profiles. SIGHUP keeps its
    /// terminal-hangup meaning, so closing a terminal still quits.
    Reload,
}

/// The blocked set of handled signals.
pub struct Signals {
    set: libc::sigset_t,
}

impl Signals {
    /// Blocks the signals on the calling thread. Call before spawning
    /// threads.
    pub fn block() -> io::Result<Self> {
        let mut set = MaybeUninit::<libc::sigset_t>::uninit();
        // SAFETY: `set` is initialised by sigemptyset before any other use.
        let set = unsafe {
            libc::sigemptyset(set.as_mut_ptr());
            for signal in HANDLED {
                libc::sigaddset(set.as_mut_ptr(), signal);
            }
            set.assume_init()
        };
        // SAFETY: `set` is a valid signal set; the old mask is not needed.
        let res = unsafe { libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut()) };
        if res != 0 {
            return Err(io::Error::from_raw_os_error(res));
        }
        Ok(Signals { set })
    }

    /// Blocks the calling thread until one of the signals arrives.
    pub fn wait(&self) -> io::Result<Signal> {
        let mut signal = 0;
        // SAFETY: `set` is valid and the signals are blocked.
        let res = unsafe { libc::sigwait(&self.set, &mut signal) };
        if res != 0 {
            return Err(io::Error::from_raw_os_error(res));
        }
        Ok(match signal {
            libc::SIGUSR1 => Signal::Reload,
            other => Signal::Terminate(other),
        })
    }
}
