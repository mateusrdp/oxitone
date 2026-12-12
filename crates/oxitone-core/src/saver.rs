//! Debounced saving on a background thread.
//!
//! Changes are sent as snapshots; the writer keeps only the latest one per
//! file and writes once a quiet period has passed without further changes
//! (capped, so continuous editing still saves regularly). While nothing is
//! pending the thread blocks on its channel without any deadline; a
//! deadline exists only between a change and its write, so an idle app
//! never wakes up. File operations that must not race with pending saves
//! (rename, delete, ...) run on the same thread through
//! [`Saver::with_store`], after everything pending has been written. This
//! thread is also the only writer, which the store's fixed temporary file
//! names rely on.

use std::collections::HashMap;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::profile::Profile;
use crate::store::{AppState, PipelineKind, ProfileStore, StoreError};

/// How long to wait for further changes before writing.
#[derive(Debug, Clone, Copy)]
pub struct Debounce {
    /// Write once no change arrived for this long.
    pub quiet: Duration,
    /// Write at the latest this long after the first unsaved change.
    pub max_delay: Duration,
}

impl Default for Debounce {
    fn default() -> Self {
        Debounce {
            quiet: Duration::from_millis(500),
            max_delay: Duration::from_secs(5),
        }
    }
}

type StoreJob = Box<dyn FnOnce(&ProfileStore) + Send>;

enum Message {
    Profile {
        kind: PipelineKind,
        name: String,
        profile: Box<Profile>,
    },
    State(Box<AppState>),
    /// Writes everything pending, then runs the job.
    Run(StoreJob),
}

/// Handle to the writer thread. Dropping it writes everything pending and
/// joins the thread.
pub struct Saver {
    messages: Option<mpsc::Sender<Message>>,
    thread: Option<JoinHandle<()>>,
}

impl Saver {
    /// Starts the writer. `on_error` is called on the writer thread for every
    /// failed write.
    pub fn spawn(
        store: ProfileStore,
        debounce: Debounce,
        on_error: impl Fn(StoreError) + Send + 'static,
    ) -> Saver {
        let (messages, receiver) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("oxitone-saver".into())
            .spawn(move || Writer::new(store, debounce, on_error).run(receiver))
            .expect("spawning the saver thread");
        Saver {
            messages: Some(messages),
            thread: Some(thread),
        }
    }

    /// Schedules a profile write.
    pub fn save_profile(&self, kind: PipelineKind, name: impl Into<String>, profile: Profile) {
        self.send(Message::Profile {
            kind,
            name: name.into(),
            profile: Box::new(profile),
        });
    }

    /// Schedules a write of `state.json`.
    pub fn save_state(&self, state: AppState) {
        self.send(Message::State(Box::new(state)));
    }

    /// Writes everything pending, then runs `job` with the store on the
    /// writer thread and returns its result.
    pub fn with_store<R: Send + 'static>(
        &self,
        job: impl FnOnce(&ProfileStore) -> R + Send + 'static,
    ) -> R {
        let (reply, result) = mpsc::sync_channel(1);
        self.send(Message::Run(Box::new(move |store| {
            // The caller is blocked on `result`, so it is still there.
            let _ = reply.send(job(store));
        })));
        result.recv().expect("the saver thread runs every job")
    }

    /// Writes everything pending and waits until it is on disk.
    pub fn flush(&self) {
        self.with_store(|_| ());
    }

    fn send(&self, message: Message) {
        self.messages
            .as_ref()
            .expect("sender lives until drop")
            .send(message)
            .expect("the saver thread lives until drop");
    }
}

impl Drop for Saver {
    fn drop(&mut self) {
        drop(self.messages.take());
        if let Some(thread) = self.thread.take() {
            if thread.join().is_err() {
                log::error!("the saver thread panicked");
            }
        }
    }
}

struct Writer<E> {
    store: ProfileStore,
    debounce: Debounce,
    on_error: E,
    profiles: HashMap<(PipelineKind, String), Box<Profile>>,
    state: Option<Box<AppState>>,
    first_change: Option<Instant>,
    deadline: Option<Instant>,
}

impl<E: Fn(StoreError)> Writer<E> {
    fn new(store: ProfileStore, debounce: Debounce, on_error: E) -> Self {
        Writer {
            store,
            debounce,
            on_error,
            profiles: HashMap::new(),
            state: None,
            first_change: None,
            deadline: None,
        }
    }

    fn run(mut self, receiver: mpsc::Receiver<Message>) {
        loop {
            let message = match self.deadline {
                None => match receiver.recv() {
                    Ok(message) => message,
                    Err(mpsc::RecvError) => break,
                },
                Some(deadline) => {
                    let wait = deadline.saturating_duration_since(Instant::now());
                    match receiver.recv_timeout(wait) {
                        Ok(message) => message,
                        Err(RecvTimeoutError::Timeout) => {
                            self.write_pending();
                            continue;
                        }
                        Err(RecvTimeoutError::Disconnected) => break,
                    }
                }
            };
            match message {
                Message::Profile {
                    kind,
                    name,
                    profile,
                } => {
                    self.profiles.insert((kind, name), profile);
                    self.arm();
                }
                Message::State(state) => {
                    self.state = Some(state);
                    self.arm();
                }
                Message::Run(job) => {
                    self.write_pending();
                    job(&self.store);
                }
            }
        }
        self.write_pending();
    }

    /// Restarts the quiet period, within the cap from the first change.
    fn arm(&mut self) {
        let now = Instant::now();
        let first = *self.first_change.get_or_insert(now);
        self.deadline = Some((now + self.debounce.quiet).min(first + self.debounce.max_delay));
    }

    fn write_pending(&mut self) {
        self.first_change = None;
        self.deadline = None;
        let profiles = self
            .profiles
            .drain()
            .map(|((kind, name), profile)| self.store.save(kind, &name, &profile));
        let state = self.state.take().map(|state| self.store.save_state(&state));
        for result in profiles.chain(state).collect::<Vec<_>>() {
            if let Err(e) = result {
                (self.on_error)(e);
            }
        }
    }
}
