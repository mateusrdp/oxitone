//! The thread that owns the engine. It sleeps until a hop is due or the control
//! side wants something else, separates, and tells through [`Event`]s how it goes.
//!
//! UNTESTED: an hour of playing on any card but the RTX 3080 Ti.
//! - Done: memory and late hops are measured by `stems-bench play`.
//! - Known: an hour on that card had no late hop once the engine had settled.
//! - Unknown: whether other cards keep their speed, and their drivers' memory.
//! - Left: step 4 of "What is left to do" in `docs/gpu-support.md`.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::calibrate::PassTimes;
use crate::processor::{Shared, Tap};
use crate::resample::Blocks;
use crate::{
    Engine, EngineKind, EngineSpec, Error, Hops, Link, Result, Separator, Settings, StemProcessor,
    StreamFormat, Timing,
};
use oxitone_core::ring::{Ring, load};
use oxitone_core::wake::Wake;

/// More than the longest delay, window and hop together.
const INPUT_S: usize = 21;
/// Below the desktop and the audio server, which matter more.
const NICE: i32 = 10;
/// Threads that the engines start have the same name, unless they get their own.
const THREAD_NAME: &str = "stems";

/// Hops of a newly loaded Vulkan engine that are not heard. Nvidia's driver
/// compiles running kernels again, and once, before the 27th hop, that makes
/// passes take twice as long as usual. Passes without the pauses between hops
/// do not bring it on reliably.
///
/// UNTESTED: other makers' drivers. Done: every card waits. Known: Nvidia's
/// driver needs it. Unknown: whether AMD's or Intel's does. Left: step 3 of
/// "What is left to do" in `docs/gpu-support.md`.
const VULKAN_SETTLING: usize = 30;

/// What a hop offered to the user has to spare. Longer pauses let the card clock
/// down, and passes then take up to 10 % longer.
const SPARE: f64 = 1.1;

/// Loads an engine. Called on the worker's thread.
pub type Loader = Box<dyn FnMut(EngineSpec) -> Result<Box<dyn Engine>> + Send>;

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
    /// The 99th percentile pass takes more than its share of the hop. The
    /// setting of the hop given is the shortest that this machine keeps up with.
    TooSlow { shortest_hop_s: f64 },
    /// `TooSlow` no longer holds.
    KeepsUp,
    /// The original was played because stems came too late, this many times
    /// since the stream's format last changed.
    Late(u64),
    /// A calibration is done. The hop is the shortest that this machine keeps
    /// up with, and a tenth. It is not taken into use by itself.
    Calibrated { hop_s: f64 },
    /// The original plays until new settings arrive.
    Failed(Error),
    /// The engine and its memory are freed.
    Released,
}

/// What the control side wants, and the way to the audio thread.
#[derive(Default)]
struct Desk {
    /// Counts the changes, so that the worker never answers an old one.
    generation: u64,
    /// `None` is off.
    settings: Option<Settings>,
    link: Option<Link>,
    /// The engine whose stems the audio thread hears or waits for.
    running: Option<EngineSpec>,
    /// The input position up to which the worker has nothing to do, or `None`
    /// while it has.
    rests_until: Option<u64>,
}

struct Control {
    desk: Mutex<Desk>,
    calibrate: AtomicBool,
    quit: AtomicBool,
}

/// The control side. It owns the worker and with it the one engine, which stays
/// loaded while streams come and go.
pub struct StemRemover {
    control: Arc<Control>,
    wake: Arc<Wake>,
    thread: Option<JoinHandle<()>>,
}

impl StemRemover {
    /// Starts the worker, which has nothing to do yet.
    pub fn spawn(loader: Loader, events: impl FnMut(Event) + Send + 'static) -> Result<Self> {
        let wake = Arc::new(Wake::new()?);
        let control = Arc::new(Control {
            desk: Mutex::default(),
            calibrate: AtomicBool::new(false),
            quit: AtomicBool::new(false),
        });
        let (worker_wake, worker_control) = (wake.clone(), control.clone());
        // Engines cannot move between threads, so the worker is made on its own.
        let run = move || {
            let worker = Worker {
                wake: worker_wake,
                control: worker_control,
                loader,
                events: Box::new(events),
                seen: 0,
                engine: None,
                stream: None,
                calibrating: false,
                settling: 0,
                late: 0,
            };
            worker.run();
        };
        let thread = std::thread::Builder::new()
            .name(THREAD_NAME.into())
            .spawn(run)?;
        Ok(Self {
            control,
            wake,
            thread: Some(thread),
        })
    }

    /// Starts the worker for one stream of stereo or mono.
    pub fn new(
        format: StreamFormat,
        settings: Settings,
        loader: Loader,
        events: impl FnMut(Event) + Send + 'static,
    ) -> Result<(Self, StemProcessor)> {
        let (processor, link) = StemProcessor::new(format, 2, &[[0, 1]]);
        let remover = Self::spawn(loader, events)?;
        remover.update(Some(link), Some(settings))?;
        Ok((remover, processor))
    }

    /// Changes the stream, the settings or both. Without settings, the engine
    /// is freed and the original plays without a delay.
    ///
    /// The old settings stay in use until the new ones are ready, unless the
    /// stream, engine, model or window changes: then the original plays meanwhile, at
    /// the new delay. The same settings again load an engine that failed.
    pub fn update(&self, link: Option<Link>, settings: Option<Settings>) -> Result<Option<Timing>> {
        let mut desk = self.control.desk();
        let Some(format) = link.as_ref().or(desk.link.as_ref()).map(|link| link.format) else {
            return Err(Error::Engine("there is no stream".into()));
        };
        let timing = settings.map(|s| Timing::new(format, &s)).transpose()?;
        desk.generation += 1;
        desk.rests_until = None;
        desk.settings = settings;
        if link.is_some() {
            desk.link = link;
            desk.running = None;
        }
        let engine = settings.map(|settings| settings.spec());
        let mut original = desk.running != engine;
        if original {
            desk.running = None;
        }
        if let Some(link) = &mut desk.link {
            match timing {
                None if link.input.take().is_some() => {
                    link.taps
                        .send(Box::new(Tap::bypass(Some(self.wake.clone()))));
                }
                None => {}
                Some(timing) => {
                    let input = link.input.get_or_insert_with(|| {
                        original = true;
                        let capacity = (INPUT_S * format.rate as usize).next_power_of_two();
                        // The silence before the first frame can be read like any other audio.
                        Arc::new(Ring::new(2 * format.pairs, capacity, capacity as u64))
                    });
                    if original {
                        let tap = Tap::original(&timing, input.clone(), self.wake.clone());
                        link.taps.send(Box::new(tap));
                    }
                }
            }
        }
        drop(desk);
        self.wake.wake();
        Ok(timing)
    }

    /// Checks the settings and hands them to the worker.
    pub fn set_settings(&self, settings: Settings) -> Result<Option<Timing>> {
        self.update(None, Some(settings))
    }

    /// Times the next 100 passes, then reports the shortest hop this machine
    /// keeps up with. The passes are those of the stream, because on their own,
    /// without the pauses between hops, they are faster. New settings cancel it.
    pub fn calibrate(&self) {
        self.control.calibrate.store(true, Ordering::Release);
        self.wake.wake();
    }

    /// How much of a stem is removed from every channel, from 0 to 1.
    pub fn set_amount(&self, stem: usize, amount: f32) {
        if let Some(link) = &self.control.desk().link {
            let amounts = link.amounts();
            (0..link.shared.amounts.len()).for_each(|channel| amounts.set(channel, stem, amount));
        }
    }

    fn shared<T>(&self, read: impl FnOnce(&Shared) -> T) -> Option<T> {
        self.control
            .desk()
            .link
            .as_ref()
            .map(|link| read(&link.shared))
    }

    /// The delay in use, in frames.
    pub fn delay(&self) -> usize {
        self.shared(|shared| shared.delay.load(Ordering::Relaxed) as usize)
            .unwrap_or_default()
    }

    /// How often the original was played because stems came too late.
    pub fn late_hops(&self) -> u64 {
        self.shared(|shared| shared.late.load(Ordering::Relaxed))
            .unwrap_or_default()
    }

    /// The closest finished stems came to being late, in frames, since the last call.
    pub fn take_least_slack(&self) -> Option<i64> {
        let slack = self.shared(|shared| shared.slack.swap(i64::MAX, Ordering::Relaxed))?;
        (slack != i64::MAX).then_some(slack)
    }

    /// Whether the worker has done all that the settings and the audio so far
    /// ask for. For tests that play faster than in real time.
    pub(crate) fn is_caught_up(&self) -> bool {
        let desk = self.control.desk();
        let input = desk.link.as_ref().and_then(|link| link.input.as_ref());
        let end = input.map_or(0, |input| input.end());
        desk.rests_until.is_some_and(|until| end < until)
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

/// Whether the calling thread is the worker or one that an engine started. A
/// panic there is caught or ends only the engine, so the program can go on.
pub fn is_engine_thread() -> bool {
    let mut name = [0u8; 16];
    // SAFETY: writes at most 16 bytes, the terminating zero included.
    unsafe { libc::prctl(libc::PR_GET_NAME, name.as_mut_ptr()) };
    name.starts_with(THREAD_NAME.as_bytes()) && name[THREAD_NAME.len()] == 0
}

struct LoadedEngine {
    spec: EngineSpec,
    separator: Separator<Box<dyn Engine>>,
}

struct Worker {
    wake: Arc<Wake>,
    control: Arc<Control>,
    loader: Loader,
    events: Box<dyn FnMut(Event) + Send>,
    /// The generation last looked at.
    seen: u64,
    engine: Option<LoadedEngine>,
    stream: Option<Stream>,
    calibrating: bool,
    /// Hops left before the stream is heard.
    settling: usize,
    late: u64,
}

impl Control {
    fn desk(&self) -> MutexGuard<'_, Desk> {
        self.desk.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn quits(&self) -> bool {
        self.quit.load(Ordering::Acquire)
    }
}

impl Worker {
    fn run(mut self) {
        // SAFETY: plain system call; on Linux it affects this thread, and the
        // threads that the engine starts from it.
        unsafe { libc::setpriority(libc::PRIO_PROCESS, 0, NICE) };
        while !self.control.quits() {
            // Burn panics on lost devices and full memory.
            let step = catch_unwind(AssertUnwindSafe(|| self.step()));
            let failure = match step {
                Ok(result) => result.err(),
                Err(panic) => Some(Error::from_panic(&panic_text(&*panic))),
            };
            if let Some(error) = failure {
                self.stream = None;
                self.unload();
                self.play_original();
                (self.events)(Event::Failed(error));
            }
            let mut desk = self.control.desk();
            if let Some(link) = &mut desk.link {
                link.taps.collect();
            }
            let waits = desk.generation == self.seen;
            let next_wake = self.stream.as_ref().map_or(u64::MAX, Stream::next_wake);
            desk.rests_until = waits.then_some(next_wake);
            drop(desk);
            if waits {
                self.wake.wait();
            }
        }
        self.unload();
    }

    /// Freeing an engine can panic as well, if its device is gone.
    fn unload(&mut self) {
        let engine = self.engine.take();
        let _ = catch_unwind(AssertUnwindSafe(|| drop(engine)));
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

        let desk = self.control.desk();
        if desk.generation == self.seen {
            return Ok(());
        }
        self.seen = desk.generation;
        let settings = desk.settings;
        let link = desk.link.as_ref();
        let source = link.and_then(|link| {
            let input = link.input.clone()?;
            Some((link.format, input, link.shared.clone()))
        });
        drop(desk);
        self.calibrating = false;
        let (Some(settings), Some((format, input, shared))) = (settings, source) else {
            self.stream = None;
            if self.engine.is_some() {
                self.unload();
                // glibc keeps hundreds of megabytes of what an engine freed.
                #[cfg(target_env = "gnu")]
                // SAFETY: may be called at any time from any thread.
                unsafe {
                    libc::malloc_trim(0)
                };
                (self.events)(Event::Released);
            }
            return Ok(());
        };
        let timing = Timing::new(format, &settings)?;
        let spec = settings.spec();
        if self
            .engine
            .as_ref()
            .is_none_or(|engine| engine.spec != spec)
        {
            self.stream = None;
            // First, because two engines may not fit on the card.
            self.unload();
            (self.events)(Event::Loading(settings.engine));
            self.engine = Some(LoadedEngine {
                spec,
                separator: Separator::new((self.loader)(spec)?),
            });
            self.settling = match settings.engine {
                EngineKind::Vulkan => VULKAN_SETTLING,
                EngineKind::Cuda | EngineKind::Cpu => 0,
            };
            if self.control.desk().generation != self.seen || self.control.quits() {
                return Ok(());
            }
        }
        self.late = shared.late.load(Ordering::Relaxed);
        self.start(Source { input, shared }, timing, settings)
    }

    /// Before the old stems run out, unless something newer is wanted already.
    fn play_original(&mut self) {
        let mut desk = self.control.desk();
        if desk.generation != self.seen {
            return;
        }
        desk.running = None;
        let Desk {
            settings: Some(settings),
            link: Some(link),
            ..
        } = &mut *desk
        else {
            return;
        };
        if let (Ok(timing), Some(input)) = (Timing::new(link.format, settings), &link.input) {
            let tap = Tap::original(&timing, input.clone(), self.wake.clone());
            link.taps.send(Box::new(tap));
        }
    }

    fn finish_calibration(&mut self) {
        let Some(stream) = &self.stream else {
            return;
        };
        if self.calibrating && stream.times.len() >= PassTimes::CALIBRATION {
            self.calibrating = false;
            let hop_s = offered_hop(&stream.timing, &stream.times);
            (self.events)(Event::Calibrated { hop_s });
        }
    }

    fn start(&mut self, source: Source, timing: Timing, settings: Settings) -> Result<()> {
        let Some(engine) = &mut self.engine else {
            return Ok(());
        };
        let stream = Stream::start(source, timing, settings, &mut engine.separator)?;
        self.stream = Some(stream);
        self.connect();
        Ok(())
    }

    /// Hands the stream to the audio thread. While it settles, the audio thread
    /// wakes the worker for it but plays the original.
    fn connect(&mut self) {
        let Some(stream) = &self.stream else {
            return;
        };
        let mut desk = self.control.desk();
        if desk.generation != self.seen {
            return;
        }
        desk.running = Some(stream.settings.spec());
        let stems = (self.settling == 0).then(|| stream.stems.clone());
        let input = stream.source.input.clone();
        let tap = Tap::original(&stream.timing, input, self.wake.clone());
        if let Some(link) = &mut desk.link {
            let tap = tap.with_stems(stems, stream.next_wake());
            link.taps.send(Box::new(tap));
        }
        drop(desk);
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
        match stream.advance(&mut engine.separator)? {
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
                let late = stream.source.shared.late.load(Ordering::Relaxed);
                if late > self.late {
                    (self.events)(Event::Late(late));
                }
                self.late = late;
                let shortest = stream.times.shortest_hop_s();
                let slow = stream.times.len() >= PassTimes::ENOUGH && shortest > hop_s;
                if slow != stream.slow {
                    (self.events)(match slow {
                        true => Event::TooSlow {
                            shortest_hop_s: offered_hop(&stream.timing, &stream.times),
                        },
                        false => Event::KeepsUp,
                    });
                }
                stream.slow = slow;
            }
            Progress::TooFarBehind => {
                let source = stream.source.clone();
                let (timing, settings) = (stream.timing, stream.settings);
                self.start(source, timing, settings)?;
            }
        }
        Ok(())
    }
}

fn offered_hop(timing: &Timing, times: &PassTimes) -> f64 {
    timing.hop_from(SPARE * times.shortest_hop_s())
}

enum Progress {
    Nothing,
    Done,
    TooFarBehind,
}

/// Where a stream's audio comes from.
#[derive(Clone)]
struct Source {
    input: Arc<Ring>,
    shared: Arc<Shared>,
}

/// The worker's side of one set of settings.
struct Stream {
    source: Source,
    timing: Timing,
    settings: Settings,
    down: Blocks,
    up: Blocks,
    /// One for each pair of channels.
    hops: Vec<Hops>,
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
        source: Source,
        timing: Timing,
        settings: Settings,
        separator: &mut Separator<Box<dyn Engine>>,
    ) -> Result<Self> {
        let (unit, pairs) = (timing.unit, timing.pairs);
        // One unit more, for the resampler to settle.
        let units = timing.window.div_ceil(timing.unit_44k) + 1;
        let end = source.input.end();
        let run = (timing.delay().div_ceil(unit) + 2).min(timing.longest_run());
        let first = end - ((run + timing.lookahead_units) * unit + timing.resampling) as u64;
        let capacity = 2 * (timing.delay() + timing.hop()) + (run + 1) * unit;
        let stem_channels = pairs * timing.stem_channels;
        let mut stream = Self {
            source,
            timing,
            settings,
            down: Blocks::new(unit, timing.unit_44k, 2 * pairs)?,
            up: Blocks::new(timing.unit_44k, unit, stem_channels)?,
            hops: (0..pairs).map(|_| Hops::new(&timing)).collect(),
            stems: Arc::new(Ring::new(stem_channels, capacity, first)),
            position: end - (units * unit) as u64,
            times: PassTimes::default(),
            slow: false,
        };
        stream.pass(separator, units, run)?;
        Ok(stream)
    }

    fn next_wake(&self) -> u64 {
        self.position + self.timing.hop() as u64
    }

    fn advance(&mut self, separator: &mut Separator<Box<dyn Engine>>) -> Result<Progress> {
        let hops = (self.source.input.end() - self.position) as usize / self.timing.hop();
        // Hops that were missed are caught up with in one pass.
        let units = hops * self.timing.hop_units;
        if units == 0 {
            return Ok(Progress::Nothing);
        }
        if units > self.timing.longest_run() || !self.pass(separator, units, units)? {
            return Ok(Progress::TooFarBehind);
        }
        Ok(Progress::Done)
    }

    /// Takes `units` blocks of input and delivers `run` blocks of stems. False
    /// if the input was already gone.
    fn pass(
        &mut self,
        separator: &mut Separator<Box<dyn Engine>>,
        units: usize,
        run: usize,
    ) -> Result<bool> {
        let input = &self.source.input;
        let pairs = self.timing.pairs;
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
        let mut audio_44k = Vec::with_capacity(units * self.timing.unit_44k * 2 * pairs);
        self.down.process(&audio, &mut audio_44k)?;
        let run_44k = run * self.timing.unit_44k;
        let of_pair = self.timing.stem_channels;
        let channels = pairs * of_pair;
        let mut stems_44k = vec![0.0; run_44k * channels];
        for (pair, hops) in self.hops.iter_mut().enumerate() {
            let frames = audio_44k.chunks_exact(2 * pairs);
            let audio: Vec<f32> = frames
                .flat_map(|frame| [frame[2 * pair], frame[2 * pair + 1]])
                .collect();
            let stems = hops.advance(separator, &audio, run_44k)?;
            let frames = stems.chunks_exact(of_pair);
            for (all, stems) in stems_44k.chunks_exact_mut(channels).zip(frames) {
                all[pair * of_pair..][..of_pair].copy_from_slice(stems);
            }
        }
        let mut stems = Vec::with_capacity(run * self.timing.unit * channels);
        self.up.process(&stems_44k, &mut stems)?;
        self.stems.write(run * self.timing.unit, |frame, channel| {
            stems[frame * channels + channel]
        });
        Ok(true)
    }
}

pub(crate) fn panic_text(panic: &(dyn std::any::Any + Send)) -> String {
    let text = panic.downcast_ref::<String>().map(String::as_str);
    let text = text.or_else(|| panic.downcast_ref::<&str>().copied());
    text.unwrap_or("the engine panicked").to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Model;

    /// Without it, one slightly slower pass made the view call the hop that a
    /// calibration had just set too slow.
    #[test]
    fn an_offered_hop_has_a_tenth_to_spare() {
        let format = StreamFormat {
            rate: 48_000,
            max_block: 1024,
            pairs: 1,
        };
        let timing = Timing::new(format, &Settings::new(EngineKind::Cuda, Model::default()));
        let timing = timing.unwrap();
        let passes = |ms| {
            let mut times = PassTimes::default();
            (0..PassTimes::CALIBRATION).for_each(|_| times.add(Duration::from_millis(ms)));
            times
        };
        let hop_s = offered_hop(&timing, &passes(200));
        assert!(passes(219).shortest_hop_s() <= hop_s);
        assert!(passes(230).shortest_hop_s() > hop_s);
    }
}
