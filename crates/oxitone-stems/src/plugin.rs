//! Stem removal as a plugin of the output pipeline.
//!
//! Chains are built anew for every rate, layout and order, and loading an
//! engine takes seconds to minutes. So the plugin has a [`StemHost`] that
//! outlives the chains and owns the only engine; what a chain gets is a view
//! of the host's stream.
//!
//! UNTESTED: the app with a card other than the RTX 3080 Ti.
//! - Done: the view warns about such a card and offers the CPU engine.
//! - Known: changing settings, switching off and on, and new rates and layouts
//!   work on that card.
//! - Unknown: the same on other cards, and suspending the computer on any.
//! - Left: step 5 of "What is left to do" in `docs/gpu-support.md`.

use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use oxitone_core::{
    ChannelLayout, ChannelSettings, MeterWriter, Plugin, PluginControl, PluginInfo, PluginSettings,
    Processor, SettingsError,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    Amounts, CardCheck, EngineKind, Engines, Error, Event, Link, Loader, Model, Pair, SAMPLE_RATE,
    SHIFT_RANGE, STEMS, Settings, StemProcessor, StemRemover, StreamFormat, Timing, WINDOWS,
    window_s,
};

/// PipeWire's default for its largest block. Longer ones work, and take from
/// the time the worker has.
const MAX_BLOCK: usize = 2048;

/// What the user sets. The amounts belong to a channel group; there is only one
/// engine, so everything else is taken from the first group.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StemSettings {
    pub engine: EngineKind,
    pub model: Model,
    pub window_s: f64,
    pub hop_s: f64,
    pub lookahead_s: f64,
    pub crossfade_s: f64,
    pub shifts: usize,
    pub remove: Removal,
}

/// How much of each stem is removed, from 0 to 1. Those that the model does
/// not have are kept for one that does.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Removal {
    pub drums: f64,
    pub bass: f64,
    pub other: f64,
    pub vocals: f64,
    pub guitar: f64,
    pub piano: f64,
}

impl Removal {
    /// In the order of [`STEMS`].
    pub fn amounts(&self) -> [f64; STEMS.len()] {
        let r = self;
        [r.drums, r.bass, r.other, r.vocals, r.guitar, r.piano]
    }

    pub fn from_amounts(amounts: [f64; STEMS.len()]) -> Self {
        let [drums, bass, other, vocals, guitar, piano] = amounts;
        Self {
            drums,
            bass,
            other,
            vocals,
            guitar,
            piano,
        }
    }
}

impl Default for StemSettings {
    /// Vulkan, because it runs without a toolkit and its first start is shorter.
    fn default() -> Self {
        Self::defaults(EngineKind::Vulkan, Model::default())
    }
}

impl StemSettings {
    /// The best values found for an engine and a model, with nothing removed.
    pub fn defaults(engine: EngineKind, model: Model) -> Self {
        let settings = Settings::new(engine, model);
        Self {
            engine,
            model,
            window_s: settings.window as f64 / f64::from(SAMPLE_RATE),
            hop_s: settings.hop_s,
            lookahead_s: settings.lookahead_s,
            crossfade_s: settings.crossfade_s,
            shifts: settings.shifts,
            remove: Removal::default(),
        }
    }

    /// Back to the defaults of the chosen engine and model, amounts aside.
    pub fn restored(&self) -> Self {
        Self {
            remove: self.remove,
            ..Self::defaults(self.engine, self.model)
        }
    }

    /// With another model. The hop stays, unless it is the old model's default.
    pub fn with_model(&self, model: Model) -> Self {
        let hop_s = |model| Self::defaults(self.engine, model).hop_s;
        let is_default = self.hop_s == hop_s(self.model);
        Self {
            model,
            hop_s: if is_default { hop_s(model) } else { self.hop_s },
            ..*self
        }
        .clamped()
    }

    /// With another engine, and the hop that suits its speed. The window stays,
    /// unless it is the old engine's default: one that CUDA keeps up with is too
    /// long for the others at their hops.
    pub fn with_engine(&self, engine: EngineKind) -> Self {
        if engine == self.engine {
            return *self;
        }
        let old = Self::defaults(self.engine, self.model);
        let new = Self::defaults(engine, self.model);
        let is_default = self.window() == old.window();
        Self {
            engine,
            window_s: if is_default {
                new.window_s
            } else {
                self.window_s
            },
            hop_s: new.hop_s,
            ..*self
        }
        .clamped()
    }

    /// Whether anything is removed that the model can tell apart.
    pub fn removes(&self) -> bool {
        let amounts = self.remove.amounts();
        amounts[..self.model.stems().len()].iter().any(|a| *a > 0.0)
    }

    fn window(&self) -> usize {
        let wanted = self.window_s * f64::from(SAMPLE_RATE);
        let distance = |window: &usize| (*window as f64 - wanted).abs();
        let nearest = WINDOWS.into_iter();
        nearest
            .min_by(|a, b| distance(a).total_cmp(&distance(b)))
            .unwrap_or(WINDOWS[2])
    }

    /// The settings held to their ranges, and to what fits together.
    pub fn clamped(&self) -> Self {
        let window = self.window();
        let shifts = self.shifts.clamp(1, 4);
        let shifted = if shifts > 1 { SHIFT_RANGE } else { 0 };
        let lookahead_s = self.lookahead_s.clamp(0.0, 1.0);
        // Both lengths are rounded to blocks of up to 0.1 s at odd rates.
        let room = (window - shifted) as f64 / f64::from(SAMPLE_RATE) - lookahead_s - 0.03;
        Self {
            engine: self.engine,
            model: self.model,
            window_s: window_s(window),
            hop_s: self.hop_s.clamp(0.05, room.min(3.0)),
            lookahead_s,
            crossfade_s: self.crossfade_s.clamp(0.0, lookahead_s),
            shifts,
            remove: Removal::from_amounts(self.remove.amounts().map(|a| a.clamp(0.0, 1.0))),
        }
    }

    fn engine_settings(&self) -> Settings {
        let held = self.clamped();
        Settings {
            engine: held.engine,
            model: held.model,
            window: held.window(),
            hop_s: held.hop_s,
            lookahead_s: held.lookahead_s,
            crossfade_s: held.crossfade_s,
            shifts: held.shifts,
        }
    }
}

/// What the user is told. The original plays in every state except `Running`,
/// `TooSlow` and `Calibrating`.
#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    Off,
    ModelMissing,
    Loading(EngineKind),
    Settling,
    Running,
    TooSlow { shortest_hop_s: f64 },
    Calibrating,
    Failed(String),
}

/// Sent to the application, on whatever thread it happened.
#[derive(Debug, Clone, PartialEq)]
pub enum Notice {
    Status(Status),
    /// The shortest hop this machine keeps up with, to be made a setting.
    Calibrated {
        hop_s: f64,
    },
    /// The rate or layout changed, and with it the delay.
    Stream,
    /// [`StemHost::check_card`] knows more now.
    Card,
}

struct Stream {
    format: StreamFormat,
    layout: ChannelLayout,
    processor: StemProcessor,
    amounts: Amounts,
    /// Kept until there is a worker to give it to.
    link: Option<Link>,
}

#[derive(Default)]
struct Inner {
    stream: Option<Stream>,
    remover: Option<StemRemover>,
    /// `None` while the plugin is bypassed.
    settings: Option<Settings>,
    status: Option<Status>,
    /// The control created last. Older ones belong to chains already replaced.
    newest: u64,
}

/// Says what is known about the card an engine would use. Can take a moment.
type Checker = Arc<dyn Fn(EngineKind) -> CardCheck + Send + Sync>;

/// Owns the engine, its worker and the stream, for as long as the program runs.
pub struct StemHost {
    loader: Mutex<Option<Loader>>,
    notify: Box<dyn Fn(Notice) + Send + Sync>,
    checker: Checker,
    /// What was found, or `None` while a thread looks.
    checks: Mutex<HashMap<EngineKind, Option<CardCheck>>>,
    inner: Mutex<Inner>,
    me: Weak<StemHost>,
}

impl StemHost {
    /// Nothing is loaded and no thread started before the plugin is first
    /// switched on.
    pub fn new(engines: Engines, notify: impl Fn(Notice) + Send + Sync + 'static) -> Arc<Self> {
        let checker = engines.clone();
        let checker = Arc::new(move |kind| checker.check_card(kind));
        Self::with_loader(engines.loader(), checker, notify)
    }

    pub fn with_loader(
        loader: Loader,
        checker: Checker,
        notify: impl Fn(Notice) + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new_cyclic(|me| Self {
            loader: Mutex::new(Some(loader)),
            notify: Box::new(notify),
            checker,
            checks: Mutex::default(),
            inner: Mutex::default(),
            me: me.clone(),
        })
    }

    pub fn status(&self) -> Status {
        self.inner().status.clone().unwrap_or(Status::Off)
    }

    /// What is known about the card that an engine would use. `None` until a
    /// thread has looked; [`Notice::Card`] follows.
    pub fn check_card(&self, kind: EngineKind) -> Option<CardCheck> {
        let mut checks = self.checks();
        if let Some(check) = checks.get(&kind) {
            return check.clone();
        }
        let (checker, me) = (self.checker.clone(), self.me.clone());
        let look = move || {
            // A driver's bug should not leave the answer open for good.
            let check = catch_unwind(AssertUnwindSafe(|| checker(kind)));
            let check = check.unwrap_or_else(|_| CardCheck::Unusable("the driver failed".into()));
            if let Some(host) = me.upgrade() {
                host.checks().insert(kind, Some(check));
                (host.notify)(Notice::Card);
            }
        };
        let thread = std::thread::Builder::new().name("stems-cards".into());
        match thread.spawn(look) {
            Ok(_) => _ = checks.insert(kind, None),
            Err(e) => log::warn!("stem removal: cannot look at the card: {e}"),
        }
        None
    }

    fn checks(&self) -> MutexGuard<'_, HashMap<EngineKind, Option<CardCheck>>> {
        self.checks.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The delay that `settings` give the current stream, in seconds.
    pub fn delay_s(&self, settings: &StemSettings) -> Result<f64, String> {
        let stream = self.inner().stream.as_ref().map(|stream| stream.format);
        let format = stream.unwrap_or(StreamFormat {
            rate: 48_000,
            max_block: MAX_BLOCK,
            pairs: 1,
        });
        let timing = Timing::new(format, &settings.engine_settings());
        timing.map(|t| t.delay_s()).map_err(|e| e.to_string())
    }

    /// Looks for the shortest hop, which takes 100 hops.
    pub fn calibrate(&self) {
        let mut inner = self.inner();
        let runs = matches!(inner.status, Some(Status::Running | Status::TooSlow { .. }));
        if let Some(remover) = inner.remover.as_ref().filter(|_| runs) {
            remover.calibrate();
            inner.status = Some(Status::Calibrating);
            drop(inner);
            (self.notify)(Notice::Status(Status::Calibrating));
        }
    }

    /// Tries again after a failure, or once the model is there.
    pub fn retry(&self) {
        let inner = self.inner();
        if let (Some(remover), Some(settings)) = (&inner.remover, inner.settings)
            && let Err(e) = remover.update(None, Some(settings))
        {
            log::error!("stem removal: {e}");
        }
    }

    /// How many passes a hop takes with the stream's channels.
    pub fn pairs(&self) -> usize {
        self.inner().stream.as_ref().map_or(1, |s| s.format.pairs)
    }

    /// Whether the plugin was ever switched on, so that a worker runs.
    pub fn has_worker(&self) -> bool {
        self.inner().remover.is_some()
    }

    /// Whether the worker has nothing left to do, for tests without a clock.
    #[doc(hidden)]
    pub fn is_caught_up(&self) -> bool {
        let inner = self.inner();
        inner.remover.as_ref().is_none_or(StemRemover::is_caught_up)
    }

    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The stream's processor for a new chain, and the control's number.
    fn attach(&self, rate: u32, layout: &ChannelLayout) -> (StemProcessor, u64) {
        let mut inner = self.inner();
        inner.newest += 1;
        let newest = inner.newest;
        if let Some(stream) = &inner.stream
            && (stream.format.rate, &stream.layout) == (rate, layout)
        {
            return (stream.processor.sibling(), newest);
        }
        let pairs = pairs(layout);
        let format = StreamFormat {
            rate,
            max_block: MAX_BLOCK,
            pairs: pairs.len(),
        };
        let (processor, link) = StemProcessor::new(format, layout.channels(), &pairs);
        inner.stream = Some(Stream {
            format,
            layout: layout.clone(),
            processor: processor.sibling(),
            amounts: link.amounts(),
            link: Some(link),
        });
        drop(inner);
        (self.notify)(Notice::Stream);
        (processor, newest)
    }

    /// Takes the settings of all channels, and returns the delay in frames.
    fn apply(&self, settings: ChannelSettings<'_>) -> usize {
        let mut wanted = None;
        let mut inner = self.inner();
        let Inner {
            stream: Some(stream),
            ..
        } = &mut *inner
        else {
            return 0;
        };
        if let ChannelSettings::Groups {
            groups,
            channel_group,
        } = settings
        {
            let of = |group: usize| groups.get(group)?.as_any().downcast_ref::<StemSettings>();
            wanted = of(0).map(StemSettings::engine_settings);
            for (channel, &group) in channel_group.iter().enumerate() {
                let amounts = of(group).map(|s| s.clamped().remove.amounts());
                for (stem, amount) in amounts.unwrap_or_default().into_iter().enumerate() {
                    stream.amounts.set(channel, stem, amount as f32);
                }
            }
        }
        let timing = wanted
            .map(|wanted| Timing::new(stream.format, &wanted))
            .transpose();
        let (delay, error) = match timing {
            Ok(timing) => (timing.map_or(0, |timing| timing.delay()), None),
            Err(error) => (0, Some(error)),
        };
        if error.is_some() {
            wanted = None;
        }
        let started = inner.remover.is_some() || wanted.is_some();
        let has_link = inner.stream.as_ref().is_some_and(|s| s.link.is_some());
        if started && (wanted != inner.settings || has_link) {
            inner.settings = wanted;
            if let Err(e) = self.update(&mut inner) {
                inner.status = Some(Status::Failed(e.to_string()));
            } else if wanted.is_none() {
                inner.status = Some(Status::Off);
            }
        }
        if let Some(error) = error {
            inner.status = Some(Status::Failed(error.to_string()));
        }
        let status = inner.status.clone();
        drop(inner);
        if let Some(status @ (Status::Off | Status::Failed(_))) = status {
            (self.notify)(Notice::Status(status));
        }
        delay
    }

    /// Gives the worker the stream and settings, and starts it if needed.
    fn update(&self, inner: &mut Inner) -> crate::Result<()> {
        if inner.remover.is_none() {
            let loader = self
                .loader
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take();
            let loader = loader.ok_or(Error::Engine("the worker did not start".into()))?;
            let me = self.me.clone();
            inner.remover = Some(StemRemover::spawn(loader, move |event| {
                if let Some(host) = me.upgrade() {
                    host.on_event(event);
                }
            })?);
        }
        let link = inner.stream.as_mut().and_then(|stream| stream.link.take());
        if let Some(remover) = &inner.remover {
            remover.update(link, inner.settings)?;
        }
        Ok(())
    }

    /// Called when a chain is gone. The last one takes the engine with it.
    fn detach(&self, control: u64) {
        let mut inner = self.inner();
        if control != inner.newest {
            return;
        }
        inner.settings = None;
        if inner.remover.is_some()
            && let Err(e) = self.update(&mut inner)
        {
            log::error!("stem removal: {e}");
        }
        inner.stream = None;
        inner.status = Some(Status::Off);
        drop(inner);
        (self.notify)(Notice::Status(Status::Off));
    }

    /// On the worker's thread.
    fn on_event(&self, event: Event) {
        let status = match event {
            Event::Pass(_) => return,
            Event::Late(count) => {
                // Several a second when the hop is far too short.
                let level = match count.is_power_of_two() {
                    true => log::Level::Warn,
                    false => log::Level::Debug,
                };
                log::log!(level, "stem removal: late, {count} times so far");
                return;
            }
            Event::Released => {
                log::info!("stem removal: engine freed");
                return;
            }
            Event::Loading(kind) => Status::Loading(kind),
            Event::Settling(_) => Status::Settling,
            Event::Running(timing) => {
                log::info!(
                    "stem removal: hop {:.3} s, delay {} frames",
                    timing.hop_s(),
                    timing.delay()
                );
                Status::Running
            }
            Event::KeepsUp => Status::Running,
            Event::TooSlow { shortest_hop_s } => Status::TooSlow { shortest_hop_s },
            Event::Calibrated { hop_s } => {
                (self.notify)(Notice::Calibrated { hop_s });
                Status::Running
            }
            Event::Failed(Error::NoModel) => Status::ModelMissing,
            Event::Failed(error) => Status::Failed(error.to_string()),
        };
        let mut inner = self.inner();
        // The worker may still be answering what is no longer wanted.
        if inner.settings.is_none() || inner.status.as_ref() == Some(&status) {
            return;
        }
        // Passes go on during a calibration, whose end is what counts.
        let calibrating = inner.status == Some(Status::Calibrating);
        if calibrating && matches!(status, Status::TooSlow { .. }) {
            return;
        }
        log::info!("stem removal: {status:?}");
        inner.status = Some(status.clone());
        drop(inner);
        (self.notify)(Notice::Status(status));
    }
}

/// Left and right belong together, by name or, on interfaces without speaker
/// names, by number. What has no partner is separated on its own.
pub(crate) fn pairs(layout: &ChannelLayout) -> Vec<Pair> {
    let names: Vec<&str> = layout.positions().iter().map(|p| p.as_str()).collect();
    let partner = |name: &str| -> Option<String> {
        if let Some(number) = name.strip_prefix("AUX") {
            let number: usize = number.parse().ok()?;
            return (number.is_multiple_of(2)).then(|| format!("AUX{}", number + 1));
        }
        let at = name.rfind('L')?;
        Some(format!("{}R{}", &name[..at], &name[at + 1..]))
    };
    let mut pairs: Vec<Pair> = Vec::new();
    for (channel, name) in names.iter().enumerate() {
        let right = partner(name).and_then(|name| names.iter().position(|other| *other == name));
        if let Some(right) = right
            && !pairs.as_flattened().contains(&channel)
            && !pairs.as_flattened().contains(&right)
        {
            pairs.push([channel, right]);
        }
    }
    for channel in 0..names.len() {
        if !pairs.as_flattened().contains(&channel) {
            pairs.push([channel, channel]);
        }
    }
    pairs
}

pub struct StemsPlugin(Arc<StemHost>);

impl StemsPlugin {
    pub const INFO: PluginInfo = PluginInfo {
        id: "stem_removal",
        name: "Stem removal",
        settings_version: 1,
        bypassed_by_default: true,
    };

    pub fn new(host: Arc<StemHost>) -> Self {
        Self(host)
    }
}

impl Plugin for StemsPlugin {
    fn info(&self) -> PluginInfo {
        Self::INFO
    }

    fn default_settings(&self) -> Box<dyn PluginSettings> {
        Box::new(StemSettings::default())
    }

    fn decode_settings(
        &self,
        version: u32,
        value: Value,
    ) -> Result<Box<dyn PluginSettings>, SettingsError> {
        if version > Self::INFO.settings_version {
            return Err(SettingsError::Newer {
                found: version,
                supported: Self::INFO.settings_version,
            });
        }
        let settings: StemSettings = serde_json::from_value(value)?;
        Ok(Box::new(settings.clamped()))
    }

    fn accepts(&self, settings: &dyn PluginSettings) -> bool {
        settings.as_any().is::<StemSettings>()
    }

    fn instantiate(
        &self,
        sample_rate: f64,
        layout: &ChannelLayout,
        initial: ChannelSettings<'_>,
        _meters: MeterWriter,
    ) -> (Box<dyn Processor>, Box<dyn PluginControl>) {
        let (processor, number) = self.0.attach(sample_rate.round() as u32, layout);
        let control = Control {
            delay: self.0.apply(initial),
            host: self.0.clone(),
            number,
        };
        (Box::new(ChainProcessor(processor)), Box::new(control))
    }
}

struct Control {
    host: Arc<StemHost>,
    number: u64,
    delay: usize,
}

impl PluginControl for Control {
    fn apply(&mut self, settings: ChannelSettings<'_>) {
        self.delay = self.host.apply(settings);
    }

    fn latency(&self) -> usize {
        self.delay
    }
}

impl Drop for Control {
    fn drop(&mut self) {
        self.host.detach(self.number);
    }
}

struct ChainProcessor(StemProcessor);

impl Processor for ChainProcessor {
    fn prepare(&mut self, _sample_rate: f64, _max_frames: usize, _layout: &ChannelLayout) {}

    fn begin_overlap(&mut self) {
        self.0.begin_overlap();
    }

    fn process(&mut self, buffers: &mut [&mut [f32]]) {
        self.0.process(buffers);
    }

    fn latency(&self) -> usize {
        self.0.delay()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn left_and_right_are_separated_together() {
        let of = |layout: &str| pairs(&ChannelLayout::parse(layout));
        assert_eq!(of("FL,FR"), [[0, 1]]);
        assert_eq!(of("MONO"), [[0, 0]]);
        assert_eq!(of("FL,FR,FC,LFE,RL,RR"), [[0, 1], [4, 5], [2, 2], [3, 3]]);
        assert_eq!(of("AUX0,AUX1,AUX2"), [[0, 1], [2, 2]]);
        assert_eq!(of("FR,FL"), [[1, 0]]);
    }

    #[test]
    fn another_engine_brings_its_own_window_and_hop() {
        let of = |engine| StemSettings::defaults(engine, Model::default());
        for from in [EngineKind::Cuda, EngineKind::Vulkan, EngineKind::Cpu] {
            for to in [EngineKind::Cuda, EngineKind::Vulkan, EngineKind::Cpu] {
                assert_eq!(of(from).with_engine(to), of(to), "{from:?} to {to:?}");
            }
        }
        let chosen = StemSettings {
            window_s: 3.0,
            shifts: 2,
            ..of(EngineKind::Cuda)
        };
        let changed = chosen.with_engine(EngineKind::Vulkan);
        assert_eq!((changed.window_s, changed.shifts), (3.0, 2));
        assert_eq!(changed.hop_s, of(EngineKind::Vulkan).hop_s);
    }

    #[test]
    fn settings_are_held_to_what_fits() {
        for window_s in [0.0, 2.0, 3.0, 5.0, 7.8, 60.0] {
            for shifts in [0, 1, 4, 9] {
                for (hop_s, lookahead_s) in [(0.0, 0.0), (9.0, 9.0), (3.0, 0.1)] {
                    let settings = StemSettings {
                        window_s,
                        shifts,
                        hop_s,
                        lookahead_s,
                        crossfade_s: 5.0,
                        ..StemSettings::default()
                    };
                    for rate in [32_000, 44_100, 48_000, 96_000, 192_000] {
                        for pairs in 1..=5 {
                            let format = StreamFormat {
                                rate,
                                max_block: MAX_BLOCK,
                                pairs,
                            };
                            Timing::new(format, &settings.engine_settings()).unwrap();
                        }
                    }
                    let held = settings.clamped();
                    assert_eq!(held, held.clamped());
                }
            }
        }
    }
}
