//! The plugin in chains built by a controller, as the PipeWire side builds
//! them, with stand-in engines.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use oxitone_core::plugins::Limiter;
use oxitone_core::{
    Chain, ChainController, ChannelLayout, Grouping, Meters, PipelineKind, Profile, Registry,
};
use oxitone_stems::{
    CardCheck, Engine, EngineKind, Error, Loader, Model, Notice, Removal, Result, STEMS, Spectrum,
    Status, StemHost, StemSettings, StemsPlugin,
};

const BLOCK: usize = 1024;

/// As if there were a card that nobody has tested, and no Nvidia card.
fn checker() -> Arc<dyn Fn(EngineKind) -> CardCheck + Send + Sync> {
    Arc::new(|kind| match kind {
        EngineKind::Vulkan => CardCheck::Untested("Some card".into()),
        EngineKind::Cuda => CardCheck::Unusable("an Nvidia card was not found".into()),
        EngineKind::Cpu => CardCheck::Tested,
    })
}
const ID: &str = StemsPlugin::INFO.id;

/// Returns the input as the drums, and tells when it is freed.
struct Copy(Sender<()>);

impl Drop for Copy {
    fn drop(&mut self) {
        let _ = self.0.send(());
    }
}

impl Engine for Copy {
    fn run(&mut self, mut spectrum: Vec<f32>, wave: Vec<f32>, _: usize) -> Result<Spectrum> {
        spectrum.resize(spectrum.len() * STEMS.len(), 0.0);
        Ok(Spectrum {
            spectrum,
            wave: vec![0.0; wave.len() * STEMS.len()],
        })
    }
}

struct Rig {
    host: Arc<StemHost>,
    registry: Arc<Registry>,
    controller: ChainController,
    chain: Box<Chain>,
    profile: Profile,
    layout: ChannelLayout,
    notices: Receiver<Notice>,
    loads: Arc<AtomicUsize>,
    freed: Receiver<()>,
    played: usize,
}

fn tone(i: usize) -> f32 {
    (i as f32 * 0.02).sin() * 0.5
}

impl Rig {
    fn new(layout: &str) -> Self {
        let loads = Arc::new(AtomicUsize::new(0));
        let count = loads.clone();
        let (sender, freed) = channel();
        let loader: Loader = Box::new(move |_| {
            count.fetch_add(1, Ordering::Relaxed);
            Ok(Box::new(Copy(sender.clone())))
        });
        Self {
            freed,
            ..Self::with_loader(layout, loads, loader)
        }
    }

    fn with_loader(layout: &str, loads: Arc<AtomicUsize>, loader: Loader) -> Self {
        let (sender, notices) = channel();
        let sender = Mutex::new(sender);
        let host = StemHost::with_loader(loader, checker(), move |notice| {
            let _ = sender.lock().unwrap().send(notice);
        });
        let mut registry = Registry::builtin();
        registry.register(StemsPlugin::new(host.clone()));
        registry.place_first(PipelineKind::Output, ID);
        let registry = Arc::new(registry);
        let profile = Profile::flat();
        let meters = Meters::new(registry.len());
        let mut controller = ChainController::new(
            registry.clone(),
            PipelineKind::Output,
            meters,
            profile.clone(),
        );
        let layout = ChannelLayout::parse(layout);
        let chain = controller.build(48_000.0, 8192, &layout);
        Self {
            host,
            registry,
            controller,
            chain,
            profile,
            layout,
            notices,
            loads,
            freed: channel().1,
            played: 0,
        }
    }

    /// Short windows keep the transforms cheap.
    fn settings() -> StemSettings {
        StemSettings {
            window_s: 2.0,
            ..StemSettings::defaults(EngineKind::Cuda, Model::SixStems)
        }
    }

    fn set(&mut self, group: &str, settings: StemSettings) {
        self.profile
            .set_group_settings(&self.registry, ID, group, Box::new(settings))
            .unwrap();
        self.send();
    }

    fn bypass(&mut self, bypass: bool) {
        self.profile
            .set_bypassed(&self.registry, ID, bypass)
            .unwrap();
        self.send();
    }

    /// As the audio thread takes a new chain.
    fn send(&mut self) {
        if let Some(next) = self.controller.set_profile(self.profile.clone()) {
            let old = std::mem::replace(&mut self.chain, next);
            drop(self.chain.adopt(old));
        }
    }

    fn rebuild(&mut self, rate: f64) {
        self.chain = self.controller.build(rate, 8192, &self.layout);
    }

    fn wait_for(&self, wanted: Status) {
        loop {
            let notice = self.notices.recv_timeout(Duration::from_secs(60));
            match notice.unwrap_or_else(|_| panic!("no {wanted:?}, but {:?}", self.host.status())) {
                Notice::Status(status) if status == wanted => return,
                Notice::Status(Status::Failed(error)) => panic!("{error}"),
                _ => {}
            }
        }
    }

    /// `Off` comes before the worker has looked. Switched on again by then, it
    /// keeps the engine.
    fn wait_until_freed(&self) {
        self.freed.recv_timeout(Duration::from_secs(60)).unwrap();
    }

    /// Without this, the stems come late on a busy machine, and the original
    /// is heard.
    fn wait_for_the_worker(&self) {
        let start = Instant::now();
        while !self.host.is_caught_up() {
            assert!(start.elapsed().as_secs() < 60, "the worker is stuck");
            std::thread::sleep(Duration::from_micros(200));
        }
    }

    /// The same tone in every channel.
    fn play(&mut self, blocks: usize) -> Vec<Vec<f32>> {
        let mut out = vec![Vec::new(); self.layout.channels()];
        for _ in 0..blocks {
            let input: Vec<f32> = (0..BLOCK).map(|i| tone(self.played + i)).collect();
            let mut data = vec![input; out.len()];
            let mut slices: Vec<&mut [f32]> = data.iter_mut().map(|d| &mut d[..]).collect();
            self.chain.process(&mut slices);
            self.chain.take_finished();
            self.played += BLOCK;
            for (out, data) in out.iter_mut().zip(data) {
                out.extend(data);
            }
            self.wait_for_the_worker();
        }
        out
    }
}

fn level(audio: &[f32]) -> f32 {
    audio.iter().fold(0.0, |worst, s| worst.max(s.abs()))
}

fn largest_step(audio: &[f32]) -> f32 {
    let steps = audio.windows(2).map(|pair| (pair[1] - pair[0]).abs());
    steps.fold(0.0, f32::max)
}

fn drums(amount: f64) -> StemSettings {
    StemSettings {
        remove: Removal {
            drums: amount,
            ..Removal::default()
        },
        ..Rig::settings()
    }
}

#[test]
fn nothing_loads_until_it_is_switched_on_and_bypass_frees_it() {
    let mut rig = Rig::new("FL,FR");
    assert_eq!(rig.controller.latency(), 0);
    let out = rig.play(20);
    assert!((0..out[0].len()).all(|i| out[0][i] == tone(i)), "untouched");
    assert_eq!(rig.loads.load(Ordering::Relaxed), 0);
    assert_eq!(rig.host.status(), Status::Off);

    rig.set("all", drums(1.0));
    assert_eq!(rig.loads.load(Ordering::Relaxed), 0, "still bypassed");
    rig.bypass(false);
    let seconds = rig.host.delay_s(&drums(1.0)).unwrap();
    assert_eq!(
        rig.controller.latency(),
        (seconds * 48_000.0).round() as usize
    );
    rig.wait_for(Status::Running);
    rig.play(70);
    assert!(level(&rig.play(20)[0]) < 5e-3, "removed");
    assert_eq!(rig.chain.latency(), rig.controller.latency());

    rig.bypass(true);
    assert_eq!(rig.controller.latency(), 0);
    rig.play(10);
    let from = rig.played;
    let out = rig.play(5);
    assert!((0..out[0].len()).all(|i| out[0][i] == tone(from + i)));
    assert_eq!(rig.loads.load(Ordering::Relaxed), 1);
    rig.wait_until_freed();
    rig.bypass(false);
    rig.wait_for(Status::Running);
    assert_eq!(rig.loads.load(Ordering::Relaxed), 2, "it was freed before");
}

#[test]
fn a_reorder_a_new_rate_and_a_new_layout_keep_the_engine() {
    let mut rig = Rig::new("FL,FR");
    rig.set("all", drums(0.5));
    rig.bypass(false);
    rig.wait_for(Status::Running);
    rig.play(70);
    let mut out = rig.play(10).swap_remove(0);
    // Twice, the second time before the first has faded in.
    for (from, to) in [(0, 2), (2, 0)] {
        rig.profile
            .move_plugin(&rig.registry, PipelineKind::Output, from, to);
        rig.send();
        out.extend(rig.play(2).swap_remove(0));
    }
    // As long as the changed input takes to be heard.
    out.extend(rig.play(60).swap_remove(0));
    assert!(largest_step(&out) < 0.0055, "{}", largest_step(&out));
    let heard = out.chunks(4096).map(level);
    assert!(heard.into_iter().all(|l| (l - 0.25).abs() < 0.01), "no gap");

    rig.rebuild(44_100.0);
    rig.play(100);
    assert!((level(&rig.play(10)[0]) - 0.25).abs() < 5e-3);
    rig.layout = ChannelLayout::parse("FL,FR,FC,LFE,SL,SR");
    rig.rebuild(48_000.0);
    rig.play(200);
    assert!((level(&rig.play(10)[3]) - 0.25).abs() < 5e-3);
    assert_eq!(rig.loads.load(Ordering::Relaxed), 1);
    assert_eq!(rig.host.status(), Status::Running);
}

#[test]
fn every_channel_has_the_same_delay_and_its_groups_amount() {
    let mut rig = Rig::new("FL,FR,FC,LFE,SL,SR");
    rig.profile.set_grouping(Grouping::Roles, &rig.layout);
    rig.set("all", drums(0.0));
    rig.set("center", drums(1.0));
    rig.set("surround", drums(0.5));
    rig.bypass(false);
    rig.wait_for(Status::Running);
    let delay = rig.controller.latency();
    rig.play(delay / BLOCK + 8);
    let from = rig.played;
    let out = rig.play(20);
    for channel in [0, 1, 3] {
        let same = |i: usize| (out[channel][i] - tone(from + i - delay)).abs() < 1e-6;
        assert!((0..out[channel].len()).all(same), "channel {channel}");
    }
    assert!(level(&out[2]) < 5e-3);
    for channel in [4, 5] {
        let half = |i: usize| (out[channel][i] - 0.5 * tone(from + i - delay)).abs() < 5e-3;
        assert!((0..out[channel].len()).all(half), "channel {channel}");
    }
}

#[test]
fn failures_are_told_and_a_retry_recovers() {
    let broken = Arc::new(AtomicUsize::new(0));
    let stage = broken.clone();
    let loader: Loader = Box::new(move |_| match stage.load(Ordering::Relaxed) {
        0 => Err(Error::NoModel),
        1 => panic!("out of memory"),
        _ => Ok(Box::new(Copy(channel().0))),
    });
    let mut rig = Rig::with_loader("FL,FR", Arc::default(), loader);
    rig.set("all", drums(1.0));
    rig.bypass(false);
    rig.wait_for(Status::ModelMissing);
    let delay = rig.controller.latency();
    assert!(delay > 0);
    rig.play(delay / BLOCK + 8);
    let from = rig.played;
    let out = rig.play(4);
    assert!((0..out[0].len()).all(|i| out[0][i] == tone(from + i - delay)));

    broken.store(1, Ordering::Relaxed);
    rig.host.retry();
    loop {
        let notice = rig.notices.recv_timeout(Duration::from_secs(60)).unwrap();
        if let Notice::Status(Status::Failed(reason)) = notice {
            assert!(reason.contains("out of memory"), "{reason}");
            break;
        }
    }

    broken.store(2, Ordering::Relaxed);
    rig.host.retry();
    rig.wait_for(Status::Running);
}

#[test]
fn a_released_pipeline_frees_the_engine_and_an_unknown_rate_is_refused() {
    let mut rig = Rig::new("FL,FR");
    rig.set("all", drums(1.0));
    rig.bypass(false);
    rig.wait_for(Status::Running);
    rig.controller.release();
    rig.wait_for(Status::Off);
    rig.wait_until_freed();
    rig.rebuild(48_000.0);
    rig.wait_for(Status::Running);
    assert_eq!(rig.loads.load(Ordering::Relaxed), 2);

    rig.rebuild(48_001.0);
    assert_eq!(rig.controller.latency(), 0);
    assert!(matches!(rig.host.status(), Status::Failed(_)));
}

#[test]
fn profiles_keep_the_settings_and_old_ones_load_unchanged() {
    let rig = Rig::new("FL,FR");
    let mut profile = Profile::flat();
    let settings = StemSettings {
        engine: EngineKind::Cpu,
        model: Model::FourStems,
        window_s: 7.8,
        hop_s: 1.5,
        lookahead_s: 0.4,
        crossfade_s: 0.2,
        shifts: 3,
        remove: Removal {
            vocals: 0.8,
            piano: 1.0,
            ..Removal::default()
        },
    };
    profile
        .set_group_settings(&rig.registry, ID, "all", Box::new(settings))
        .unwrap();
    profile.set_bypassed(&rig.registry, ID, false).unwrap();
    let json = profile.to_json().unwrap();
    let again = Profile::from_json(&rig.registry, json.clone()).unwrap();
    assert_eq!(again, profile);
    assert_eq!(again.settings::<StemSettings>(ID, "all"), Some(&settings));

    // As M19 wrote them.
    let plugin = rig.registry.get(ID).unwrap();
    let old = serde_json::json!({
        "engine": "cuda", "window_s": 3.0, "hop_s": 0.3, "lookahead_s": 0.2,
        "crossfade_s": 0.05, "shifts": 2,
        "remove": { "drums": 0.0, "bass": 0.0, "other": 0.0, "vocals": 1.0,
                    "guitar": 0.5, "piano": 0.0 },
    });
    let decoded = plugin.decode_settings(1, old).unwrap();
    let expected = StemSettings {
        window_s: 3.0,
        hop_s: 0.3,
        lookahead_s: 0.2,
        shifts: 2,
        remove: Removal {
            vocals: 1.0,
            guitar: 0.5,
            ..Removal::default()
        },
        ..StemSettings::defaults(EngineKind::Cuda, Model::SixStems)
    };
    assert_eq!(decoded.as_any().downcast_ref(), Some(&expected));

    let old = serde_json::json!({
        "version": 1, "grouping": "linked",
        "plugins": { "limiter": { "settings_version": 1, "bypass": false, "groups": {} } },
        "order": ["parametric_eq", "graphic_eq", "limiter"],
    });
    let profile = Profile::from_json(&rig.registry, old.clone()).unwrap();
    assert_eq!(profile.to_json().unwrap(), old);
    let plugin = rig.registry.get(ID).unwrap();
    assert!(profile.is_bypassed(plugin));
    let order = profile.chain_order(&rig.registry, PipelineKind::Output);
    assert_eq!(order.first(), rig.registry.index_of(ID).as_ref());
    assert_eq!(
        order.last(),
        rig.registry.index_of(Limiter::INFO.id).as_ref()
    );
    let input = profile.chain_order(&rig.registry, PipelineKind::Input);
    assert!(!input.contains(&rig.registry.index_of(ID).unwrap()));
}

/// Counts how many of it exist. The input is its guitar, or its other if it has
/// no guitar.
struct Guitarist {
    stems: usize,
    alive: Arc<AtomicUsize>,
}

impl Engine for Guitarist {
    fn run(&mut self, spectrum: Vec<f32>, wave: Vec<f32>, _: usize) -> Result<Spectrum> {
        let input = if self.stems > 4 { 4 } else { 2 };
        let mut stems = vec![0.0; spectrum.len() * self.stems];
        stems[input * spectrum.len()..][..spectrum.len()].copy_from_slice(&spectrum);
        Ok(Spectrum {
            spectrum: stems,
            wave: vec![0.0; wave.len() * self.stems],
        })
    }
}

impl Drop for Guitarist {
    fn drop(&mut self) {
        self.alive.fetch_sub(1, Ordering::SeqCst);
    }
}

#[test]
fn another_model_replaces_the_engine_and_keeps_the_amounts() {
    let alive = Arc::new(AtomicUsize::new(0));
    let loads = Arc::new(AtomicUsize::new(0));
    let (count, engines) = (loads.clone(), alive.clone());
    let loader: Loader = Box::new(move |spec| {
        count.fetch_add(1, Ordering::Relaxed);
        assert_eq!(engines.fetch_add(1, Ordering::SeqCst), 0, "one at a time");
        Ok(Box::new(Guitarist {
            stems: spec.model.stems().len(),
            alive: engines.clone(),
        }))
    });
    let mut rig = Rig::with_loader("FL,FR,FC", loads, loader);
    let six = StemSettings {
        remove: Removal {
            guitar: 1.0,
            piano: 0.3,
            ..Removal::default()
        },
        ..Rig::settings()
    };
    let four = StemSettings {
        model: Model::FourStems,
        ..six
    };
    assert!(six.removes() && !four.removes());
    rig.set("all", six);
    rig.bypass(false);
    rig.wait_for(Status::Running);
    let delay = rig.controller.latency();
    rig.play(140);
    let mut out = rig.play(10);
    for channel in &out {
        assert!(level(channel) < 5e-3, "the guitar is removed");
    }

    // The four-stem model has it in its other, which stays.
    rig.set("all", four);
    out = rig.play(60);
    rig.wait_for(Status::Running);
    let from = rig.played;
    let later = rig.play(60);
    for (out, later) in out.iter_mut().zip(later) {
        let same = |i: usize| (later[i] - tone(from + i - delay)).abs() < 1e-6;
        assert!((0..later.len()).all(same));
        out.extend(later);
        // The tone's own steps are 0.01, and a fade adds its slope.
        assert!(largest_step(out) < 0.0105, "{}", largest_step(out));
    }
    assert_eq!(rig.controller.latency(), delay);
    rig.set(
        "all",
        StemSettings {
            remove: Removal {
                other: 1.0,
                ..four.remove
            },
            ..four
        },
    );
    rig.play(10);
    assert!(rig.play(10).iter().all(|channel| level(channel) < 5e-3));

    rig.set("all", six);
    rig.wait_for(Status::Running);
    rig.play(140);
    assert!(rig.play(10).iter().all(|channel| level(channel) < 5e-3));
    assert_eq!(rig.loads.load(Ordering::Relaxed), 3);
    assert_eq!(alive.load(Ordering::SeqCst), 1);
}

#[test]
fn the_defaults_come_back_and_leave_the_amounts() {
    for model in Model::ALL {
        for engine in [EngineKind::Cuda, EngineKind::Vulkan, EngineKind::Cpu] {
            let defaults = StemSettings::defaults(engine, model);
            let changed = StemSettings {
                window_s: 2.0,
                hop_s: 0.9,
                lookahead_s: 0.5,
                crossfade_s: 0.3,
                shifts: 3,
                remove: drums(0.4).remove,
                ..defaults
            };
            let restored = changed.restored();
            assert_eq!(restored.remove, changed.remove);
            let remove = defaults.remove;
            assert_eq!(StemSettings { remove, ..restored }, defaults);
            assert_eq!(restored.clamped(), restored, "a default that fits");
        }
    }
}

#[test]
fn the_card_is_looked_at_once_and_before_an_engine_is_loaded() {
    let looks = Arc::new(AtomicUsize::new(0));
    let (count, check) = (looks.clone(), checker());
    let (sender, notices) = channel();
    let host = StemHost::with_loader(
        Box::new(|_| panic!("nothing may be loaded")),
        Arc::new(move |kind| {
            count.fetch_add(1, Ordering::Relaxed);
            check(kind)
        }),
        move |notice| sender.send(notice).unwrap(),
    );
    for kind in [EngineKind::Vulkan, EngineKind::Cuda] {
        assert_eq!(host.check_card(kind), None);
        host.check_card(kind);
        assert_eq!(
            notices.recv_timeout(Duration::from_secs(10)),
            Ok(Notice::Card)
        );
        assert_eq!(host.check_card(kind), Some(checker()(kind)));
    }
    assert_eq!(looks.load(Ordering::Relaxed), 2);
    assert!(!host.has_worker());
}
