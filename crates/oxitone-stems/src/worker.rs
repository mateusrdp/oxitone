use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use oxitone_core::{StateSender, handover};

use crate::calibrate::PassTimes;
use crate::processor::{Shared, Tap};
use crate::resample::Blocks;
use crate::ring::{Ring, load};
use crate::wake::Wake;
use crate::{
    Engine, EngineKind, Error, Hops, Result, STEM_CHANNELS, Separator, Settings, StemProcessor,
    StreamFormat, Timing,
};

/// More than the longest delay, and more than the longest window with some hops.
const INPUT_S: usize = 12;
/// Below the desktop and the audio server, which matter more.
const NICE: i32 = 10;

/// Hops of a newly loaded Vulkan engine that are not heard. Nvidia's driver
/// compiles running kernels again, and once, before the 27th hop, that makes
/// passes take twice as long as usual. Passes without the pauses between hops
/// do not bring it on reliably.
const VULKAN_SETTLING: usize = 30;

/// Loads an engine for a window in frames. Called on the worker's thread.
pub type Loader = Box<dyn FnMut(EngineKind, usize) -> Result<Box<dyn Engine>> + Send>;

/// What the worker reports, on its own thread.
#[derive(Debug)]
pub enum Event {
    /// The original plays until `Running`.
    Loading(EngineKind),
    /// Vulkan only: the engine runs, and is heard after 30 hops.
    Settling(Timing),
    /// The settings are in use from the next block on.
    Running(Timing),
    /// One hop is done, and how long that took.
    Pass(Duration),
    /// The 99th percentile pass takes more than its share of the hop. The hop
    /// given is the shortest that this machine keeps up with.
    TooSlow { shortest_hop_s: f64 },
    /// A calibration is done, and these settings are taken into use.
    Calibrated(Settings),
    /// The original plays until new settings arrive.
    Failed(Error),
}

struct Control {
    settings: Mutex<Option<Settings>>,
    calibrate: AtomicBool,
    quit: AtomicBool,
}

/// The control side of one stream.
pub struct StemRemover {
    format: StreamFormat,
    shared: Arc<Shared>,
    control: Arc<Control>,
    wake: Arc<Wake>,
    thread: Option<JoinHandle<()>>,
}

impl StemRemover {
    /// Starts the worker, which loads the engine in the background. The
    /// original plays, already delayed, until it is ready.
    pub fn new(
        format: StreamFormat,
        settings: Settings,
        loader: Loader,
        events: impl FnMut(Event) + Send + 'static,
    ) -> Result<(Self, StemProcessor)> {
        let timing = Timing::new(format, &settings)?;
        let rate = format.rate as usize;
        let capacity = (INPUT_S * rate).next_power_of_two();
        // The silence before the first frame can be read like any other audio.
        let input = Arc::new(Ring::new(2, capacity, capacity as u64));
        let wake = Arc::new(Wake::new()?);
        let shared = Arc::new(Shared {
            amounts: Default::default(),
            delay: AtomicU64::new(timing.delay() as u64),
            late: AtomicU64::new(0),
            slack: AtomicI64::new(i64::MAX),
        });
        let control = Arc::new(Control {
            settings: Mutex::new(Some(settings)),
            calibrate: AtomicBool::new(false),
            quit: AtomicBool::new(false),
        });
        let (sender, receiver) = handover();
        let processor = StemProcessor::new(
            input.clone(),
            wake.clone(),
            shared.clone(),
            receiver,
            &timing,
        );
        let (worker_wake, worker_control) = (wake.clone(), control.clone());
        // Engines cannot move between threads, so the worker is made on its own.
        let run = move || {
            let worker = Worker {
                format,
                input,
                wake: worker_wake,
                control: worker_control,
                taps: sender,
                loader,
                events: Box::new(events),
                engine: None,
                stream: None,
                calibrating: false,
                settling: 0,
            };
            worker.run();
        };
        let thread = std::thread::Builder::new()
            .name("stems".into())
            .spawn(run)?;
        let remover = Self {
            format,
            shared,
            control,
            wake,
            thread: Some(thread),
        };
        Ok((remover, processor))
    }

    /// Checks the settings and hands them to the worker. The old ones stay in
    /// use until the new ones are ready, unless the engine or window changes:
    /// then the original plays meanwhile.
    pub fn set_settings(&self, settings: Settings) -> Result<Timing> {
        let timing = Timing::new(self.format, &settings)?;
        *lock(&self.control.settings) = Some(settings);
        self.wake.wake();
        Ok(timing)
    }

    /// Times the next 100 passes, then changes to the shortest hop this machine
    /// keeps up with. The passes are those of the stream, because on their own,
    /// without the pauses between hops, they are faster. New settings cancel it.
    pub fn calibrate(&self) {
        self.control.calibrate.store(true, Ordering::Release);
        self.wake.wake();
    }

    /// How much of a stem is removed, from 0 to 1. Takes effect at once, as a
    /// short ramp.
    pub fn set_amount(&self, stem: usize, amount: f32) {
        let amount = if amount.is_nan() {
            0.0
        } else {
            amount.clamp(0.0, 1.0)
        };
        self.shared.amounts[stem].store(amount.to_bits(), Ordering::Relaxed);
    }

    /// The delay in use, in frames.
    pub fn delay(&self) -> usize {
        self.shared.delay.load(Ordering::Relaxed) as usize
    }

    /// How often the original was played because stems came too late.
    pub fn late_hops(&self) -> u64 {
        self.shared.late.load(Ordering::Relaxed)
    }

    /// The closest finished stems came to being late, in frames, since the last call.
    pub fn take_least_slack(&self) -> Option<i64> {
        let slack = self.shared.slack.swap(i64::MAX, Ordering::Relaxed);
        (slack != i64::MAX).then_some(slack)
    }

    /// Ends the worker and waits for it. Dropping does not wait, because an
    /// engine that is being tuned for the first time can take minutes.
    pub fn stop(mut self) {
        self.quit();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }

    fn quit(&self) {
        self.control.quit.store(true, Ordering::Release);
        self.wake.wake();
    }
}

impl Drop for StemRemover {
    fn drop(&mut self) {
        self.quit();
    }
}

struct LoadedEngine {
    kind: EngineKind,
    window: usize,
    separator: Separator<Box<dyn Engine>>,
}

struct Worker {
    format: StreamFormat,
    input: Arc<Ring>,
    wake: Arc<Wake>,
    control: Arc<Control>,
    taps: StateSender<Tap>,
    loader: Loader,
    events: Box<dyn FnMut(Event) + Send>,
    engine: Option<LoadedEngine>,
    stream: Option<Stream>,
    calibrating: bool,
    /// Hops left before the stream is heard.
    settling: usize,
}

impl Worker {
    fn run(mut self) {
        // SAFETY: plain system call; on Linux it affects this thread, and the
        // threads that the engine starts from it.
        unsafe { libc::setpriority(libc::PRIO_PROCESS, 0, NICE) };
        while !self.control.quit.load(Ordering::Acquire) {
            // Burn panics on lost devices and full memory.
            let step = catch_unwind(AssertUnwindSafe(|| self.step()));
            let failure = match step {
                Ok(result) => result.err(),
                Err(panic) => Some(Error::Engine(panic_text(&*panic))),
            };
            if let Some(error) = failure {
                self.stream = None;
                let engine = self.engine.take();
                let _ = catch_unwind(AssertUnwindSafe(|| drop(engine)));
                (self.events)(Event::Failed(error));
            }
            self.taps.collect();
            if lock(&self.control.settings).is_none() {
                self.wake.wait();
            }
        }
    }

    fn step(&mut self) -> Result<()> {
        // First, so that the hop it came with counts.
        if self.control.calibrate.swap(false, Ordering::AcqRel)
            && let Some(stream) = &mut self.stream
        {
            stream.times = PassTimes::default();
            self.calibrating = true;
        }
        // What is due comes next, so that a change does not make it late.
        self.hops()?;
        self.finish_calibration();
        let Some(settings) = lock(&self.control.settings).take() else {
            return Ok(());
        };
        let timing = Timing::new(self.format, &settings)?;
        let loaded = |e: &LoadedEngine| (e.kind, e.window) == (settings.engine, settings.window);
        if !self.engine.as_ref().is_some_and(loaded) {
            if let Some(old) = self.stream.take() {
                // Back to the original before the old stems run out.
                let original = Tap::new(&old.timing, None, u64::MAX);
                self.taps.send(Box::new(original));
            }
            // First, because two engines may not fit on the card.
            self.engine = None;
            (self.events)(Event::Loading(settings.engine));
            self.engine = Some(LoadedEngine {
                kind: settings.engine,
                window: settings.window,
                separator: Separator::new((self.loader)(settings.engine, settings.window)?),
            });
            self.settling = match settings.engine {
                EngineKind::Vulkan => VULKAN_SETTLING,
                EngineKind::Cuda | EngineKind::Cpu => 0,
            };
            if lock(&self.control.settings).is_some() || self.control.quit.load(Ordering::Acquire) {
                return Ok(());
            }
        }
        self.calibrating = false;
        self.start(timing, settings)
    }

    fn finish_calibration(&mut self) {
        let Some(stream) = &self.stream else {
            return;
        };
        if self.calibrating && stream.times.len() >= PassTimes::CALIBRATION {
            self.calibrating = false;
            let hop_s = stream.timing.hop_from(stream.times.shortest_hop_s());
            let settings = Settings {
                hop_s,
                ..stream.settings
            };
            (self.events)(Event::Calibrated(settings));
            // Settings from the user that came meanwhile matter more.
            lock(&self.control.settings).get_or_insert(settings);
        }
    }

    fn start(&mut self, timing: Timing, settings: Settings) -> Result<()> {
        let Some(engine) = &mut self.engine else {
            return Ok(());
        };
        let stream = Stream::start(&self.input, timing, settings, &mut engine.separator)?;
        self.stream = Some(stream);
        self.connect();
        Ok(())
    }

    /// Hands the stream to the audio thread. While it settles, the audio thread
    /// wakes the worker for it but plays the original.
    fn connect(&mut self) {
        let Some(stream) = &mut self.stream else {
            return;
        };
        let stems = (self.settling == 0).then(|| stream.stems.clone());
        let tap = Tap::new(&stream.timing, stems, stream.next_wake());
        self.taps.send(Box::new(tap));
        (self.events)(match self.settling {
            0 => Event::Running(stream.timing),
            _ => Event::Settling(stream.timing),
        });
    }

    fn hops(&mut self) -> Result<()> {
        let (Some(stream), Some(engine)) = (&mut self.stream, &mut self.engine) else {
            return Ok(());
        };
        let start = Instant::now();
        match stream.advance(&self.input, &mut engine.separator)? {
            Progress::Nothing => {}
            Progress::Done => {
                let time = start.elapsed();
                let hop_s = stream.timing.hop_s();
                stream.times.add(time);
                (self.events)(Event::Pass(time));
                if self.settling > 0 {
                    self.settling -= 1;
                    if self.settling == 0 {
                        stream.times = PassTimes::default();
                        self.connect();
                    }
                    return Ok(());
                }
                let shortest_hop_s = stream.times.shortest_hop_s();
                let slow = stream.times.len() >= PassTimes::ENOUGH && shortest_hop_s > hop_s;
                if slow && !stream.slow {
                    (self.events)(Event::TooSlow { shortest_hop_s });
                }
                stream.slow = slow;
            }
            Progress::TooFarBehind => {
                let (timing, settings) = (stream.timing, stream.settings);
                self.start(timing, settings)?;
            }
        }
        Ok(())
    }
}

enum Progress {
    Nothing,
    Done,
    TooFarBehind,
}

/// The worker's side of one set of settings.
struct Stream {
    timing: Timing,
    settings: Settings,
    down: Blocks,
    up: Blocks,
    hops: Hops,
    stems: Arc<Ring>,
    /// Input position up to which audio was taken.
    position: u64,
    times: PassTimes,
    slow: bool,
}

impl Stream {
    /// Fills the window from the audio already heard, so that the stems of the
    /// whole delay are ready before the audio thread switches over.
    fn start(
        input: &Ring,
        timing: Timing,
        settings: Settings,
        separator: &mut Separator<Box<dyn Engine>>,
    ) -> Result<Self> {
        let unit = timing.unit;
        // One unit more, for the resampler to settle.
        let units = timing.window.div_ceil(timing.unit_44k) + 1;
        let end = input.end();
        let run = (timing.delay().div_ceil(unit) + 2).min(timing.longest_run());
        let first = end - ((run + timing.lookahead_units) * unit + timing.resampling) as u64;
        let capacity = 2 * (timing.delay() + timing.hop()) + (run + 1) * unit;
        let mut stream = Self {
            timing,
            settings,
            down: Blocks::new(unit, timing.unit_44k, 2)?,
            up: Blocks::new(timing.unit_44k, unit, STEM_CHANNELS)?,
            hops: Hops::new(&timing),
            stems: Arc::new(Ring::new(STEM_CHANNELS, capacity, first)),
            position: end - (units * unit) as u64,
            times: PassTimes::default(),
            slow: false,
        };
        stream.pass(input, separator, units, run)?;
        Ok(stream)
    }

    fn next_wake(&self) -> u64 {
        self.position + self.timing.hop() as u64
    }

    fn advance(
        &mut self,
        input: &Ring,
        separator: &mut Separator<Box<dyn Engine>>,
    ) -> Result<Progress> {
        let hops = (input.end() - self.position) as usize / self.timing.hop();
        // Hops that were missed are caught up with in one pass.
        let units = hops * self.timing.hop_units;
        if units == 0 {
            return Ok(Progress::Nothing);
        }
        if units > self.timing.longest_run() || !self.pass(input, separator, units, units)? {
            return Ok(Progress::TooFarBehind);
        }
        Ok(Progress::Done)
    }

    /// Takes `units` blocks of input and delivers `run` blocks of stems. False
    /// if the input was already gone.
    fn pass(
        &mut self,
        input: &Ring,
        separator: &mut Separator<Box<dyn Engine>>,
        units: usize,
        run: usize,
    ) -> Result<bool> {
        let frames = units * self.timing.unit;
        let end = self.position + frames as u64;
        let audio: Vec<f32> = (self.position..end)
            .flat_map(|position| input.frame(position))
            .map(load)
            .collect();
        if !input.is_intact(self.position, self.timing.rate as usize / 4) {
            return Ok(false);
        }
        self.position = end;
        let mut audio_44k = Vec::with_capacity(units * self.timing.unit_44k * 2);
        self.down.process(&audio, &mut audio_44k)?;
        let run_44k = run * self.timing.unit_44k;
        let stems_44k = self.hops.advance(separator, &audio_44k, run_44k)?;
        let mut stems = Vec::with_capacity(run * self.timing.unit * STEM_CHANNELS);
        self.up.process(&stems_44k, &mut stems)?;
        self.stems.write(run * self.timing.unit, |frame, channel| {
            stems[frame * STEM_CHANNELS + channel]
        });
        Ok(true)
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) fn panic_text(panic: &(dyn std::any::Any + Send)) -> String {
    let text = panic.downcast_ref::<String>().map(String::as_str);
    let text = text.or_else(|| panic.downcast_ref::<&str>().copied());
    text.unwrap_or("the engine panicked").to_owned()
}
