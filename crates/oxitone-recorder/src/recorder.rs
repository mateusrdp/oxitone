//! Starts and stops recordings, from any thread. It outlives the chains: each
//! new one is given the take that is being recorded.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::thread::JoinHandle;

use oxitone_core::{ChannelLayout, Processor, StateSender, handover};

use crate::settings::RecorderSettings;
use crate::take::{InputProcessor, RecorderProcessor, Slot, Take};
use crate::worker::{self, Event, Progress};

#[derive(Debug, Clone, Default, PartialEq)]
pub enum Status {
    #[default]
    Idle,
    /// Without progress until there is a file.
    Recording(Option<Progress>),
    /// Stopped, and the rest is being written.
    Saving,
    Saved(Progress),
    /// Stopped before anything was played. There is no file.
    Empty,
    /// What was written so far is kept.
    Failed(String),
}

/// The running pipeline, as the newest chain has it.
struct Stream {
    rate: u32,
    layout: ChannelLayout,
    slot: StateSender<Slot>,
}

#[derive(Default)]
struct Inner {
    /// `None` while the plugin is bypassed.
    settings: Option<RecorderSettings>,
    stream: Option<Stream>,
    /// To the processor of the input, once there is one.
    input: Option<StateSender<Slot>>,
    take: Slot,
    status: Status,
    workers: Vec<JoinHandle<()>>,
    /// The control created last. Older ones belong to chains already replaced.
    newest: u64,
}

pub struct Recorder {
    default_folder: PathBuf,
    notify: Box<dyn Fn() + Send + Sync>,
    inner: Mutex<Inner>,
    me: Weak<Recorder>,
}

impl Recorder {
    /// `notify` is called on any thread after what [`Recorder::status`] or
    /// [`Recorder::is_ready`] return has changed.
    pub fn new(default_folder: PathBuf, notify: impl Fn() + Send + Sync + 'static) -> Arc<Self> {
        Arc::new_cyclic(|me| Self {
            default_folder,
            notify: Box::new(notify),
            inner: Mutex::default(),
            me: me.clone(),
        })
    }

    pub fn status(&self) -> Status {
        self.inner().status.clone()
    }

    /// Whether there is a running pipeline to record, with the plugin on.
    pub fn is_ready(&self) -> bool {
        let inner = self.inner();
        inner.stream.is_some() && inner.settings.is_some()
    }

    pub fn is_recording(&self) -> bool {
        self.inner().take.is_some()
    }

    /// Whether the recording needs the input pipeline's audio, which the
    /// processor of [`Recorder::input_processor`] takes.
    pub fn wants_input(&self) -> bool {
        let inner = self.inner();
        inner
            .take
            .as_ref()
            .is_some_and(|take| take.includes_input())
    }

    /// The processor that records what the input pipeline gives, with channels
    /// as in `layout`. It has to run after the output's chain in every cycle.
    pub fn input_processor(&self, layout: &ChannelLayout) -> Box<dyn Processor> {
        let (slot, updates) = handover();
        let mut inner = self.inner();
        inner.input = Some(slot);
        Box::new(InputProcessor::new(inner.take.clone(), updates, layout))
    }

    /// Where recordings with these settings go.
    pub fn folder(&self, settings: &RecorderSettings) -> PathBuf {
        let chosen = settings.folder.as_ref().map(PathBuf::from);
        chosen.unwrap_or_else(|| self.default_folder.clone())
    }

    /// Starts a recording, unless one runs or the recorder is not ready.
    pub fn start(&self) {
        let mut inner = self.inner();
        if inner.take.is_none() {
            self.begin(&mut inner);
        }
        drop(inner);
        (self.notify)();
    }

    /// Ends the recording. The worker completes the file.
    pub fn stop(&self) {
        self.end(&mut self.inner());
        (self.notify)();
    }

    /// Ends the recording and waits until every file is complete, for the end
    /// of the program.
    pub fn finish(&self) {
        self.stop();
        let workers = std::mem::take(&mut self.inner().workers);
        for worker in workers {
            if worker.join().is_err() {
                log::error!("recorder: a worker panicked");
            }
        }
    }

    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn begin(&self, inner: &mut Inner) {
        let (Some(stream), Some(settings)) = (&mut inner.stream, &inner.settings) else {
            return;
        };
        let started =
            Take::new(stream.rate, &stream.layout, settings.include_input).and_then(|take| {
                let take = Arc::new(take);
                let worker = worker::spawn(
                    take.clone(),
                    stream.layout.clone(),
                    settings.clone(),
                    self.folder(settings),
                    {
                        let (me, take) = (self.me.clone(), Arc::downgrade(&take));
                        move |event| {
                            if let Some(recorder) = me.upgrade() {
                                recorder.on_event(&take, event);
                            }
                        }
                    },
                )?;
                Ok((take, worker))
            });
        inner.workers.retain(|worker| !worker.is_finished());
        match started {
            Ok((take, worker)) => {
                stream.slot.send(Box::new(Some(take.clone())));
                if let Some(input) = &mut inner.input {
                    input.send(Box::new(Some(take.clone())));
                }
                inner.take = Some(take);
                inner.workers.push(worker);
                inner.status = Status::Recording(None);
            }
            Err(e) => inner.status = Status::Failed(e.to_string()),
        }
    }

    fn end(&self, inner: &mut Inner) {
        let Some(take) = inner.take.take() else {
            return;
        };
        if let Some(stream) = &mut inner.stream {
            stream.slot.send(Box::new(None));
        }
        if let Some(input) = &mut inner.input {
            input.send(Box::new(None));
        }
        take.stop();
        inner.status = Status::Saving;
    }

    /// On the worker's thread.
    fn on_event(&self, take: &Weak<Take>, event: Event) {
        match &event {
            Event::Progress(_) => {}
            Event::Saved(progress) => log::info!(
                "recorded {:.1} s to {}, {:.1} s lost",
                progress.seconds,
                progress.file.display(),
                progress.lost_seconds
            ),
            Event::Empty => log::info!("nothing was played, so nothing was recorded"),
            Event::Failed(e) => log::error!("recorder: {e}"),
        }
        let mut inner = self.inner();
        let is_current =
            (inner.take.as_ref()).is_some_and(|t| std::ptr::eq(&raw const **t, take.as_ptr()));
        // A part that ends while the next one records is not news.
        if !is_current && inner.take.is_some() {
            return;
        }
        match event {
            Event::Progress(progress) if is_current => {
                inner.status = Status::Recording(Some(progress));
            }
            Event::Progress(_) => return,
            Event::Saved(progress) => inner.status = Status::Saved(progress),
            Event::Empty => inner.status = Status::Empty,
            Event::Failed(e) => {
                self.end(&mut inner);
                inner.status = Status::Failed(e.to_string());
            }
        }
        drop(inner);
        (self.notify)();
    }

    /// The processor for a new chain, and the number of its control. A file has
    /// one rate and one layout, so when they change, the recording goes on in
    /// another file.
    pub(crate) fn attach(&self, rate: f64, layout: &ChannelLayout) -> (RecorderProcessor, u64) {
        let (slot, updates) = handover();
        let new = Stream {
            rate: rate.round() as u32,
            layout: layout.clone(),
            slot,
        };
        let mut inner = self.inner();
        inner.newest += 1;
        let number = inner.newest;
        let is_same = (inner.stream.as_ref())
            .is_some_and(|old| (old.rate, &old.layout) == (new.rate, &new.layout));
        let continues = inner.take.is_some() && !is_same;
        if continues {
            self.end(&mut inner);
        }
        inner.stream = Some(new);
        if continues {
            self.begin(&mut inner);
        }
        let processor = RecorderProcessor::new(inner.take.clone(), updates, rate);
        drop(inner);
        (self.notify)();
        (processor, number)
    }

    /// Takes the plugin's settings, which count from the next recording on.
    /// Without any it is bypassed, which ends the recording.
    pub(crate) fn apply(&self, settings: Option<RecorderSettings>) {
        let mut inner = self.inner();
        if settings.is_none() {
            self.end(&mut inner);
        }
        inner.settings = settings;
        drop(inner);
        (self.notify)();
    }

    /// Called when a chain is gone. After the last one there is nothing left to
    /// record.
    pub(crate) fn detach(&self, number: u64) {
        let mut inner = self.inner();
        if number != inner.newest {
            return;
        }
        self.end(&mut inner);
        inner.stream = None;
        drop(inner);
        (self.notify)();
    }
}
