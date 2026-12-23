//! The streaming engine with stand-in models, one block at a time and without a
//! clock: the test waits for the worker after every hop.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use oxitone_stems::{
    Engine, EngineKind, Error, Event, Loader, Model, Result, STEMS, Settings, Spectrum,
    StemProcessor, StemRemover, StreamFormat, Timing, WINDOWS,
};

/// Delivers the input as the first stem, times a factor, and silence as the others.
struct StandIn {
    factor: f32,
    model: Model,
    /// Passes begun.
    passes: Arc<AtomicU64>,
    /// If set, a pass waits here first.
    gate: Option<Arc<Mutex<Receiver<()>>>>,
}

impl Engine for StandIn {
    fn run(&mut self, mut spectrum: Vec<f32>, wave: Vec<f32>, _samples: usize) -> Result<Spectrum> {
        self.passes.fetch_add(1, Ordering::Relaxed);
        if let Some(gate) = &self.gate {
            let _ = gate.lock().unwrap().recv();
        }
        let (spectrum_len, wave_len) = (spectrum.len(), wave.len());
        spectrum.iter_mut().for_each(|value| *value *= self.factor);
        spectrum.resize(spectrum_len * self.model.stems().len(), 0.0);
        Ok(Spectrum {
            spectrum,
            wave: vec![0.0; wave_len * self.model.stems().len()],
        })
    }
}

struct Player {
    remover: StemRemover,
    processor: StemProcessor,
    events: Receiver<Event>,
    passes: Arc<AtomicU64>,
    format: StreamFormat,
    /// Frames played, and the count at which the next pass is due.
    played: usize,
    due: usize,
    timing: Timing,
}

impl Player {
    fn new(format: StreamFormat, settings: Settings, factor: f32) -> Self {
        let passes = Arc::new(AtomicU64::new(0));
        let counter = passes.clone();
        Self::with_loader(
            format,
            settings,
            passes,
            Box::new(move |spec| {
                Ok(Box::new(StandIn {
                    model: spec.model,
                    factor,
                    passes: counter.clone(),
                    gate: None,
                }))
            }),
        )
    }

    fn with_loader(
        format: StreamFormat,
        settings: Settings,
        passes: Arc<AtomicU64>,
        loader: Loader,
    ) -> Self {
        let (sender, events) = channel();
        let report = move |event| drop(sender.send(event));
        let (remover, processor) = StemRemover::new(format, settings, loader, report).unwrap();
        Self {
            remover,
            processor,
            events,
            passes,
            format,
            played: 0,
            due: usize::MAX,
            timing: Timing::new(format, &settings).unwrap(),
        }
    }

    fn event(&self) -> Event {
        self.events
            .recv_timeout(Duration::from_secs(60))
            .expect("the worker is stuck")
    }

    fn wait_until_running(&mut self) {
        loop {
            match self.event() {
                Event::Running(timing) => {
                    self.timing = timing;
                    self.due = self.played + timing.hop();
                    return;
                }
                Event::Failed(error) => panic!("{error}"),
                _ => {}
            }
        }
    }

    /// Plays what a Vulkan engine needs before it is heard.
    fn settle(&mut self, input: &dyn Fn(usize) -> [f32; 2]) -> Vec<[f32; 2]> {
        loop {
            match self.event() {
                Event::Settling(timing) => {
                    self.timing = timing;
                    break;
                }
                Event::Running(_) => panic!("heard before it settled"),
                _ => {}
            }
        }
        let hop = self.timing.hop();
        self.due = self.played + hop;
        let out = self.play_without_waiting(input, 30 * hop);
        loop {
            match self.event() {
                Event::Running(_) => return out,
                Event::Pass(_) => self.due += hop,
                event => panic!("{event:?}"),
            }
        }
    }

    fn change(&mut self, settings: Settings) {
        self.remover.set_settings(settings).unwrap();
        self.wait_until_running();
    }

    fn play_without_waiting(
        &mut self,
        input: &dyn Fn(usize) -> [f32; 2],
        frames: usize,
    ) -> Vec<[f32; 2]> {
        let mut out = Vec::with_capacity(frames);
        while out.len() < frames {
            let block = self.format.max_block.min(frames - out.len());
            let frame = |i| input(self.played + i);
            let mut left: Vec<f32> = (0..block).map(|i| frame(i)[0]).collect();
            let mut right: Vec<f32> = (0..block).map(|i| frame(i)[1]).collect();
            self.processor.process(&mut [&mut left, &mut right]);
            self.played += block;
            out.extend(left.into_iter().zip(right).map(|(l, r)| [l, r]));
            if self.played >= self.due {
                self.due += self.timing.hop();
                while !matches!(self.event(), Event::Pass(_)) {}
            }
        }
        out
    }

    fn play(&mut self, input: &dyn Fn(usize) -> [f32; 2], seconds: f64) -> Vec<[f32; 2]> {
        let frames = (seconds * f64::from(self.format.rate)) as usize;
        self.play_without_waiting(input, frames)
    }
}

fn format(rate: u32, max_block: usize) -> StreamFormat {
    StreamFormat {
        rate,
        max_block,
        pairs: 1,
    }
}

/// The original plays without a delay until enough was heard to fill it, in
/// whole blocks. Then comes the change, 50 ms at up to 96 kHz.
const FILLED: usize = 2 * 1024 + 4800;

/// Short windows keep the transforms cheap, and the tests count passes at this hop.
fn quick() -> Settings {
    Settings {
        window: WINDOWS[0],
        hop_s: 0.25,
        ..Settings::new(EngineKind::Cuda, Model::SixStems)
    }
}

fn noise(i: usize) -> [f32; 2] {
    let value = |seed: u64| {
        let mut x = (i as u64 + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ seed;
        x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        (x >> 40) as f32 / (1u32 << 24) as f32 - 0.5
    };
    [value(1), value(2)]
}

fn tone(i: usize) -> [f32; 2] {
    let phase = i as f64 / 48_000.0 * std::f64::consts::TAU;
    [
        (phase * 100.0).sin() as f32 * 0.5,
        (phase * 150.0).cos() as f32 * 0.5,
    ]
}

fn largest_step(audio: &[[f32; 2]]) -> f32 {
    let steps = audio
        .windows(2)
        .flat_map(|pair| [0, 1].map(|c| (pair[1][c] - pair[0][c]).abs()));
    steps.fold(0.0, f32::max)
}

fn largest(audio: &[[f32; 2]]) -> f32 {
    audio
        .iter()
        .flatten()
        .fold(0.0, |worst, sample| worst.max(sample.abs()))
}

#[test]
fn silent_stems_leave_the_input_delayed_by_exactly_the_reported_latency() {
    for (rate, block) in [(48_000, 1024), (44_100, 441), (96_000, 256), (48_000, 5000)] {
        let passes = Arc::new(AtomicU64::new(0));
        let (open, gate): (Sender<()>, _) = channel();
        let counter = passes.clone();
        let loader: Loader = Box::new(move |spec| {
            let _ = gate.recv();
            Ok(Box::new(StandIn {
                model: spec.model,
                factor: 0.0,
                passes: counter.clone(),
                gate: None,
            }))
        });
        let mut player = Player::with_loader(format(rate, block), quick(), passes, loader);
        (0..STEMS.len()).for_each(|stem| player.remover.set_amount(stem, 1.0));
        // While the engine loads.
        let mut out = player.play(&noise, 0.3);
        open.send(()).unwrap();
        player.wait_until_running();
        out.extend(player.play(&noise, 2.5));
        let delay = player.remover.delay();
        assert_eq!(delay, player.timing.delay());
        assert_eq!(delay, player.processor.delay());
        for (i, out) in out.iter().enumerate() {
            let expected = match i {
                _ if i < delay => noise(i),
                _ if i < delay + FILLED => continue,
                _ => noise(i - delay),
            };
            assert_eq!(*out, expected, "{rate} Hz, frame {i}");
        }
        assert_eq!(player.remover.late_hops(), 0);
        assert!(player.passes.load(Ordering::Relaxed) > 8);
    }
}

#[test]
fn a_stem_that_is_the_input_is_removed_in_time_and_in_part() {
    for (rate, shifts) in [(48_000, 1), (44_100, 1), (48_000, 2)] {
        let settings = Settings { shifts, ..quick() };
        let mut player = Player::new(format(rate, 1024), settings, 1.0);
        player.wait_until_running();
        player.remover.set_amount(0, 1.0);
        player.play(&tone, 2.0);
        let left = largest(&player.play(&tone, 1.0));
        assert!(left < 2e-3, "{rate} Hz, {shifts} shifts: {left} is left");

        player.remover.set_amount(0, 0.5);
        player.play(&tone, 0.1);
        let half = largest(&player.play(&tone, 1.0));
        assert!((half - 0.25).abs() < 2e-3, "{half}");
        assert_eq!(player.remover.late_hops(), 0);
    }
}

#[test]
fn an_amount_is_a_ramp_without_a_pass() {
    let mut player = Player::new(format(48_000, 256), quick(), 1.0);
    player.wait_until_running();
    // Ends right after a pass, so that none is due during the change.
    player.play(&tone, 1.0);
    let rest = player.due - player.played;
    player.play_without_waiting(&tone, rest);
    let passes = player.passes.load(Ordering::Relaxed);
    player.remover.set_amount(0, 1.0);
    let ramp = player.play(&tone, 0.1);
    assert!(largest(&ramp[..256]) > 0.1);
    assert!(largest(&ramp[1000..]) < 2e-3);
    assert!(largest_step(&ramp) < 0.012, "{}", largest_step(&ramp));
    assert_eq!(player.passes.load(Ordering::Relaxed), passes);
}

#[test]
fn a_late_worker_fades_to_the_original_at_the_same_delay_and_back() {
    let passes = Arc::new(AtomicU64::new(0));
    let (open, gate): (Sender<()>, _) = channel();
    let gate = Arc::new(Mutex::new(gate));
    let counter = passes.clone();
    let loader: Loader = Box::new(move |spec| {
        Ok(Box::new(StandIn {
            model: spec.model,
            factor: 1.0,
            passes: counter.clone(),
            gate: Some(gate.clone()),
        }))
    });
    let mut player = Player::with_loader(format(48_000, 480), quick(), passes, loader);
    player.remover.set_amount(0, 1.0);
    (0..6).for_each(|_| open.send(()).unwrap());
    player.wait_until_running();
    let mut out = player.play(&tone, 1.3);
    assert_eq!(player.remover.late_hops(), 0);

    // No pass finishes now. The original has to be back, unchanged, once the
    // finished stems are used up.
    let due = std::mem::replace(&mut player.due, usize::MAX);
    let mut stuck = player.play(&tone, 0.3);
    while player.passes.load(Ordering::Relaxed) < 7 {
        std::thread::yield_now();
    }
    stuck.extend(player.play(&tone, 1.2));
    assert_eq!(player.remover.late_hops(), 1);
    let (delay, first) = (player.remover.delay(), player.played - 48_000 / 2);
    for (i, out) in stuck[stuck.len() - 48_000 / 2..].iter().enumerate() {
        assert_eq!(*out, tone(first + i - delay));
    }
    out.extend(stuck);

    // One pass catches up with everything that was missed.
    (0..1000).for_each(|_| open.send(()).unwrap());
    // The pass that was stuck, and the one that catches up.
    (0..2).for_each(|_| while !matches!(player.event(), Event::Pass(_)) {});
    let hop = player.timing.hop();
    player.due = due + ((player.played - due) / hop + 1) * hop;
    out.extend(player.play(&tone, 0.2));
    assert!(
        largest(&player.play(&tone, 0.05)) < 2e-3,
        "still not removed"
    );
    assert_eq!(player.remover.delay(), delay);
    // From after the tone's own abrupt start.
    let step = largest_step(&out[48_000..]);
    assert!(step < 0.012, "{step}");
}

#[test]
fn every_setting_changes_while_audio_plays_without_a_click() {
    let start = quick();
    let passes = Arc::new(AtomicU64::new(0));
    let (open, gate): (Sender<()>, _) = channel();
    let counter = passes.clone();
    let loader: Loader = Box::new(move |spec| {
        let _ = gate.recv();
        Ok(Box::new(StandIn {
            model: spec.model,
            factor: 1.0,
            passes: counter.clone(),
            gate: None,
        }))
    });
    let mut player = Player::with_loader(format(48_000, 512), start, passes, loader);
    open.send(()).unwrap();
    player.wait_until_running();
    player.remover.set_amount(0, 0.5);
    let mut out = player.play(&tone, 1.5);
    let changes = [
        Settings {
            hop_s: 0.4,
            ..start
        },
        Settings {
            hop_s: 0.1,
            ..start
        },
        Settings {
            lookahead_s: 0.25,
            ..start
        },
        Settings {
            crossfade_s: 0.0,
            ..start
        },
        Settings { shifts: 2, ..start },
        Settings {
            window: WINDOWS[1],
            ..start
        },
        Settings {
            model: Model::FourStems,
            ..start
        },
        Settings {
            engine: EngineKind::Vulkan,
            ..start
        },
        start,
    ];
    let mut before = start;
    for settings in changes {
        player.remover.set_settings(settings).unwrap();
        if settings.spec() != before.spec() {
            // The original plays while the new engine loads. Without a clock, the
            // old stems could run out before the worker gets to run.
            while !matches!(player.event(), Event::Loading(_)) {}
            player.due = usize::MAX;
            let loading = player.play(&tone, 1.0);
            assert!((largest(&loading[43_200..]) - 0.5).abs() < 1e-3);
            out.extend(loading);
            open.send(()).unwrap();
        }
        if settings.engine == EngineKind::Vulkan {
            out.extend(player.settle(&tone));
        } else {
            player.wait_until_running();
        }
        out.extend(player.play(&tone, 1.2));
        assert_eq!(
            player.remover.delay(),
            player.timing.delay(),
            "{settings:?}"
        );
        let level = largest(&out[out.len() - 9600..]);
        assert!((level - 0.25).abs() < 5e-3, "{settings:?}: level {level}");
        before = settings;
    }
    // From after the tone's own abrupt start. Its steps are at most 0.0098, and
    // the fades add their slopes.
    let step = largest_step(&out[48_000..]);
    assert!(step < 0.013, "{step}");
    assert_eq!(player.remover.late_hops(), 0);
}

#[test]
fn a_failing_engine_leaves_the_original_and_new_settings_recover() {
    struct Panics;
    impl Engine for Panics {
        fn run(&mut self, _: Vec<f32>, _: Vec<f32>, _: usize) -> Result<Spectrum> {
            panic!("device lost")
        }
    }
    let passes = Arc::new(AtomicU64::new(0));
    let counter = passes.clone();
    let loader: Loader = Box::new(move |spec| match spec.kind {
        EngineKind::Cuda => Err(Error::Engine("no toolkit".into())),
        EngineKind::Vulkan => Ok(Box::new(Panics)),
        EngineKind::Cpu => Ok(Box::new(StandIn {
            model: spec.model,
            factor: 1.0,
            passes: counter.clone(),
            gate: None,
        })),
    });
    let mut player = Player::with_loader(format(48_000, 512), quick(), passes, loader);
    player.remover.set_amount(0, 1.0);
    let failure = |player: &Player| loop {
        if let Event::Failed(error) = player.event() {
            return error.to_string();
        }
    };
    assert_eq!(failure(&player), "engine: no toolkit");
    player
        .remover
        .set_settings(Settings {
            engine: EngineKind::Vulkan,
            ..quick()
        })
        .unwrap();
    assert_eq!(failure(&player), "engine: device lost");
    let delay = Timing::new(player.format, &quick()).unwrap().delay();
    let out = player.play(&noise, 1.5);
    assert_eq!(player.remover.delay(), delay);
    assert!((delay + FILLED..out.len()).all(|i| out[i] == noise(i - delay)));

    player.change(Settings {
        engine: EngineKind::Cpu,
        ..quick()
    });
    player.play(&tone, 1.0);
    assert!(largest(&player.play(&tone, 0.5)) < 2e-3);
}

#[test]
fn a_calibration_changes_to_the_hop_that_the_machine_allows() {
    // Long, so that a slow machine finds a shorter one too.
    let settings = Settings {
        hop_s: 1.2,
        ..quick()
    };
    let mut player = Player::new(format(48_000, 512), settings, 1.0);
    player.wait_until_running();
    let before = player.timing.hop_s();
    player.remover.set_amount(0, 1.0);
    player.remover.calibrate();
    player.play(&tone, before * 99.5);
    // The 100th pass ends it.
    player.due = usize::MAX;
    player.play(&tone, before);
    let hop_s = loop {
        if let Event::Calibrated { hop_s } = player.event() {
            break hop_s;
        }
    };
    let settings = Settings { hop_s, ..settings };
    player.change(settings);
    assert!((player.timing.hop_s() - settings.hop_s).abs() < 1e-9);
    assert!(player.timing.hop_s() < before, "{settings:?}");
    player.play(&tone, 1.0);
    assert_eq!(player.remover.delay(), player.timing.delay());
    assert!(largest(&player.play(&tone, 0.2)) < 2e-3);
}

#[test]
fn a_new_vulkan_engine_is_heard_once_it_has_settled() {
    let settings = Settings {
        engine: EngineKind::Vulkan,
        ..quick()
    };
    let mut player = Player::new(format(48_000, 512), settings, 1.0);
    player.remover.set_amount(0, 1.0);
    let out = player.settle(&tone);
    let delay = player.timing.delay();
    for (i, sample) in out.iter().enumerate().skip(2 * delay) {
        assert_eq!(*sample, tone(i - delay), "frame {i}");
    }
    assert_eq!(player.remover.late_hops(), 0);
    player.play(&tone, 0.5);
    assert!(largest(&player.play(&tone, 0.2)) < 2e-3);
}
