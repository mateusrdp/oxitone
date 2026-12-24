//! How the audio thread wakes a worker without locking or allocating.

use std::fs::File;
use std::io::{Error, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};

/// Wakes the worker from any thread, the audio thread included. An `eventfd`
/// counts the wakes, so one that comes while the worker is busy is not lost.
pub struct Wake(File);

impl Wake {
    pub fn new() -> std::io::Result<Self> {
        // SAFETY: plain system call; the descriptor is checked and then owned.
        let fd = unsafe { libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) };
        if fd < 0 {
            return Err(Error::last_os_error());
        }
        // SAFETY: `fd` was just opened and has no other owner.
        Ok(Self(unsafe { File::from_raw_fd(fd) }))
    }

    /// One `write`, which never blocks. It can only fail when the counter is
    /// full, and then the worker has been woken anyway.
    pub fn wake(&self) {
        let _ = (&self.0).write(&1u64.to_ne_bytes());
    }

    /// Blocks until somebody has called [`Wake::wake`] since the last wait.
    pub fn wait(&self) {
        let mut poll = libc::pollfd {
            fd: self.0.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one valid entry. An interruption counts as a wake.
        unsafe { libc::poll(&mut poll, 1, -1) };
        let _ = (&self.0).read(&mut [0; 8]);
    }
}
