//! The PipeWire thread: main loop, registry and metadata tracking, and the
//! typed command/event channels to the rest of the application.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::thread::JoinHandle;

use pipewire::core::{CoreRc, PW_ID_CORE};
use pipewire::device::{Device as DeviceProxy, DeviceListener};
use pipewire::metadata::{Metadata, MetadataListener};
use pipewire::node::{Node, NodeListener};
use pipewire::registry::{GlobalObject, RegistryRc};
use pipewire::spa::param::ParamType;
use pipewire::spa::support::system::IoFlags;
use pipewire::spa::utils::dict::DictRef;
use pipewire::spa::utils::result::AsyncSeq;
use pipewire::types::ObjectType;
use pipewire::{channel, context::ContextRc, main_loop::MainLoopRc};

use oxitone_core::{
    ChainController, ChannelLayout, ChosenDevice, DeviceSelection, Meters, PipelineKind, Profile,
    Registry,
};

use crate::Error;
use crate::device::Defaults;
use crate::graph::{Graph, LinkInfo, NodeInfo, PortDirection, PortInfo};
use crate::pipeline::{Pipeline, Spec};
use crate::rate::RateSignal;
use crate::tap::{InputListener, Tap};
use crate::{card, volume};

/// Requests from the application to the PipeWire thread.
#[derive(Debug)]
pub enum Command {
    /// Apply a profile to a pipeline.
    SetProfile(PipelineKind, Box<Profile>),
    /// Use a device (node name), or follow the active or default device.
    SetDevice(PipelineKind, DeviceSelection),
    /// Turn a pipeline on or off.
    SetEnabled(PipelineKind, bool),
    /// Whether the input listener gets the input's audio.
    ListenToInput(bool),
    /// Remove every OxiTone object, restore the default device and stop.
    Shutdown,
}

/// Notifications from the PipeWire thread, delivered through the callback
/// given to [`spawn`] (on the PipeWire thread; forward, don't block).
#[derive(Debug, Clone)]
pub enum Event {
    /// The device a pipeline plays to or records from, and its channel
    /// layout.
    Device {
        kind: PipelineKind,
        name: String,
        description: String,
        layout: ChannelLayout,
    },
    /// The devices that can be selected for a pipeline, sorted by
    /// description. OxiTone's own nodes and sink monitors are never
    /// included.
    Devices {
        kind: PipelineKind,
        devices: Vec<Device>,
    },
    /// The device chosen in the app resolved to a different node (its card
    /// changed profile) or revealed its card or description. Store it as
    /// the new choice.
    Chosen {
        kind: PipelineKind,
        /// The node name the choice had, so a newer choice is not replaced.
        previous: String,
        device: ChosenDevice,
    },
    /// A pipeline's sample rate, once known and whenever it changes. The
    /// two pipelines can run in different driver groups at different rates.
    SampleRate { kind: PipelineKind, rate: u32 },
    /// Whether a pipeline's filter is running: audio flows through it.
    /// While it does not, its meters rest.
    Streaming { kind: PipelineKind, streaming: bool },
    /// The PipeWire thread ended, or could not connect at all.
    Stopped,
}

/// A device that can be selected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    /// PipeWire node name, stable across restarts.
    pub name: String,
    pub description: String,
    /// The card's `device.name`, if the device belongs to one.
    pub card: Option<String>,
}

/// Initial configuration of a pipeline.
#[derive(Debug, Clone)]
pub struct PipelineConfig {
    pub profile: Profile,
    /// Where the pipeline's processors publish their meters; the UI holds
    /// the same one.
    pub meters: Arc<Meters>,
    pub device: DeviceSelection,
    pub enabled: bool,
}

/// Initial configuration of both pipelines.
#[derive(Debug, Clone)]
pub struct EngineConfig {
    pub output: PipelineConfig,
    pub input: PipelineConfig,
}

/// Handle to the running PipeWire thread.
pub struct EngineHandle {
    commands: channel::Sender<Command>,
    thread: JoinHandle<Result<(), Error>>,
}

impl EngineHandle {
    /// Applies a profile to a pipeline. Changed plugins crossfade to their
    /// new settings.
    pub fn set_profile(&self, kind: PipelineKind, profile: Profile) -> Result<(), Error> {
        self.send(Command::SetProfile(kind, Box::new(profile)))
    }

    /// Uses a device (a node name from [`Event::Devices`]), or follows the
    /// active or default device.
    pub fn set_device(&self, kind: PipelineKind, device: DeviceSelection) -> Result<(), Error> {
        self.send(Command::SetDevice(kind, device))
    }

    /// Turns a pipeline on or off. While off, OxiTone's nodes are removed
    /// and audio goes directly between apps and the device.
    pub fn set_enabled(&self, kind: PipelineKind, enabled: bool) -> Result<(), Error> {
        self.send(Command::SetEnabled(kind, enabled))
    }

    /// Starts or stops giving what the input pipeline has for applications to
    /// the listener passed to [`spawn`]. While it does, the microphone runs.
    pub fn listen_to_input(&self, listen: bool) -> Result<(), Error> {
        self.send(Command::ListenToInput(listen))
    }

    fn send(&self, command: Command) -> Result<(), Error> {
        self.commands.send(command).map_err(|_| Error::Stopped)
    }

    /// Tears the graph down cleanly and waits for the thread to finish.
    pub fn shutdown(self) -> Result<(), Error> {
        // A send error means the thread already ended; join reports why.
        let _ = self.commands.send(Command::Shutdown);
        self.thread.join().map_err(|_| Error::ThreadPanicked)?
    }
}

/// Starts the PipeWire thread, running the registry's plugins on both
/// pipelines as configured by `config`. `listener` is used while
/// [`EngineHandle::listen_to_input`] is on.
pub fn spawn(
    registry: Arc<Registry>,
    config: EngineConfig,
    listener: InputListener,
    events: impl Fn(Event) + Send + 'static,
) -> EngineHandle {
    let (commands, receiver) = channel::channel();
    let thread = std::thread::Builder::new()
        .name("oxitone-pw".into())
        .spawn(move || {
            let events: Rc<dyn Fn(Event)> = Rc::new(events);
            let result = run(receiver, registry, config, listener, events.clone());
            // A failed start (no daemon, or no client.conf when only the
            // library is installed, as from an AppImage) must reach the UI too.
            if let Err(e) = &result {
                log::error!("{e}");
                events(Event::Stopped);
            }
            result
        })
        .expect("spawning the PipeWire thread");
    EngineHandle { commands, thread }
}

/// Coalesces bursts of graph changes into one reconciliation: the first
/// change sends a core sync, and reconciliation runs when the server answers
/// it, by which time every event queued before the sync has been handled.
pub struct Scheduler {
    core: CoreRc,
    pending: Cell<Option<AsyncSeq>>,
    /// Raised by the filters on the audio thread; needs no answer from the
    /// server and starts no reconciliation.
    pub rate_changed: RateSignal,
}

impl Scheduler {
    pub fn request(&self) {
        if self.pending.get().is_none() {
            match self.core.sync(0) {
                Ok(seq) => self.pending.set(Some(seq)),
                Err(e) => log::error!("core sync failed: {e}"),
            }
        }
    }

    /// Consumes a `done` event; returns whether it answers our request.
    fn complete(&self, seq: AsyncSeq) -> bool {
        if self.pending.get() == Some(seq) {
            self.pending.set(None);
            true
        } else {
            false
        }
    }
}

struct DefaultMetadata {
    proxy: Metadata,
    _listener: MetadataListener,
}

/// The output and the input pipeline. They share no state: each has its own
/// chain, profile, device and switch.
struct Pipelines {
    output: Pipeline,
    input: Pipeline,
}

impl Pipelines {
    fn get_mut(&mut self, kind: PipelineKind) -> &mut Pipeline {
        match kind {
            PipelineKind::Output => &mut self.output,
            PipelineKind::Input => &mut self.input,
        }
    }

    fn for_each(&mut self, mut f: impl FnMut(&mut Pipeline)) {
        f(&mut self.output);
        f(&mut self.input);
    }
}

/// State shared by the main-loop callbacks. Callbacks only record changes
/// and request a reconciliation; the graph is modified in one place.
struct Engine {
    graph: RefCell<Graph>,
    defaults: RefCell<Defaults>,
    metadata: RefCell<Option<DefaultMetadata>>,
    /// Sinks whose volume is followed, by node id.
    sink_watchers: RefCell<HashMap<u32, SinkWatcher>>,
    /// Syncs sent after subscribing to a sink's volume: when one returns,
    /// the sink has reported all it will, and a sink that reported none is
    /// taken as unity.
    sink_syncs: RefCell<Vec<(AsyncSeq, u32)>>,
    /// Cards whose routes and profile are followed, by device id.
    card_watchers: RefCell<HashMap<u32, CardWatcher>>,
    /// Syncs sent after subscribing to a card's routes. The first
    /// reconciliation waits for them, so it does not pick an unplugged
    /// device.
    card_syncs: RefCell<Vec<AsyncSeq>>,
    pipelines: RefCell<Pipelines>,
    tap: RefCell<Tap>,
    scheduler: Rc<Scheduler>,
    /// Set once the initial registry contents and default-device metadata
    /// are known, so the first reconciliation targets the right device.
    ready: Cell<bool>,
    /// Sync sent right after binding the default metadata; its reply means
    /// the initial properties have arrived.
    metadata_sync: Cell<Option<AsyncSeq>>,
    /// Whether that reply arrived.
    metadata_known: Cell<bool>,
    shutdown: Cell<Option<(Shutdown, AsyncSeq)>>,
}

/// A bound sink and the listener that reports its volume. The listener is
/// declared first so it is dropped before the proxy it is attached to.
struct SinkWatcher {
    _listener: NodeListener,
    _proxy: Node,
}

/// A bound card and the listener that reports its routes.
struct CardWatcher {
    _listener: DeviceListener,
    _proxy: DeviceProxy,
}

/// Teardown runs in stages, each confirmed by a server roundtrip and each
/// applied to both pipelines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shutdown {
    Unlinked,
    ChainRemoved,
    NodeRemoved,
}

fn run(
    receiver: channel::Receiver<Command>,
    plugins: Arc<Registry>,
    config: EngineConfig,
    listener: InputListener,
    events: Rc<dyn Fn(Event)>,
) -> Result<(), Error> {
    pipewire::init();
    let mainloop = MainLoopRc::new(None)?;
    let context = ContextRc::new(&mainloop, None)?;
    let core = context.connect_rc(None)?;
    let registry = core.get_registry_rc()?;

    let scheduler = Rc::new(Scheduler {
        core: core.clone(),
        pending: Cell::new(None),
        rate_changed: RateSignal::new().map_err(Error::RateSignal)?,
    });
    let new_pipeline = |kind, config: PipelineConfig| {
        Pipeline::new(
            Spec::of(kind),
            core.clone(),
            scheduler.clone(),
            events.clone(),
            ChainController::new(plugins.clone(), kind, config.meters, config.profile),
            config.device,
            config.enabled,
        )
    };
    let engine = Rc::new(Engine {
        graph: RefCell::default(),
        defaults: RefCell::default(),
        metadata: RefCell::new(None),
        sink_watchers: RefCell::default(),
        sink_syncs: RefCell::default(),
        card_watchers: RefCell::default(),
        card_syncs: RefCell::default(),
        pipelines: RefCell::new(Pipelines {
            output: new_pipeline(PipelineKind::Output, config.output),
            input: new_pipeline(PipelineKind::Input, config.input),
        }),
        tap: RefCell::new(Tap::new(core.clone(), scheduler.clone(), listener)),
        scheduler: scheduler.clone(),
        ready: Cell::new(false),
        metadata_sync: Cell::new(None),
        metadata_known: Cell::new(false),
        shutdown: Cell::new(None),
    });

    let _rate_changes = {
        let engine = engine.clone();
        mainloop
            .loop_()
            .add_io(scheduler.rate_changed.clone(), IoFlags::IN, move |signal| {
                signal.clear();
                if engine.shutdown.get().is_none() {
                    engine
                        .pipelines
                        .borrow_mut()
                        .for_each(Pipeline::update_chain_rate);
                }
            })
    };

    let _core_listener = {
        let (engine, quit_loop) = (engine.clone(), mainloop.clone());
        let mainloop = mainloop.clone();
        core.add_listener_local()
            .done(move |id, seq| {
                if id != PW_ID_CORE {
                    return;
                }
                match engine.shutdown.get() {
                    Some((Shutdown::Unlinked, s)) if s == seq => {
                        engine
                            .pipelines
                            .borrow_mut()
                            .for_each(Pipeline::teardown_chain);
                        engine.tap.borrow_mut().teardown_filter();
                        engine.sync_shutdown(Shutdown::ChainRemoved, &mainloop);
                        return;
                    }
                    Some((Shutdown::ChainRemoved, s)) if s == seq => {
                        engine
                            .pipelines
                            .borrow_mut()
                            .for_each(Pipeline::teardown_node);
                        engine.sync_shutdown(Shutdown::NodeRemoved, &mainloop);
                        return;
                    }
                    Some((Shutdown::NodeRemoved, s)) if s == seq => {
                        mainloop.quit();
                        return;
                    }
                    // Ignore late replies while tearing down.
                    Some(_) => return,
                    None => {}
                }
                let watched = {
                    let mut syncs = engine.sink_syncs.borrow_mut();
                    let at = syncs.iter().position(|(s, _)| *s == seq);
                    at.map(|i| syncs.swap_remove(i).1)
                };
                if let Some(node) = watched {
                    if engine.graph.borrow_mut().settle_volume(node) {
                        engine.scheduler.request();
                    }
                    return;
                }
                let card_synced = {
                    let mut syncs = engine.card_syncs.borrow_mut();
                    let at = syncs.iter().position(|s| *s == seq);
                    at.map(|i| syncs.swap_remove(i)).is_some()
                };
                if card_synced {
                    engine.check_ready();
                } else if engine.metadata_sync.get() == Some(seq) {
                    engine.metadata_sync.set(None);
                    engine.metadata_known.set(true);
                    engine.check_ready();
                } else if engine.scheduler.complete(seq) {
                    // Without a session manager there is no default metadata;
                    // start once the initial registry roundtrip is complete.
                    if engine.metadata.borrow().is_none() {
                        engine.ready.set(true);
                    }
                    if engine.ready.get() {
                        engine.reconcile();
                    }
                }
            })
            .error({
                let mainloop = quit_loop;
                move |id, seq, res, message| {
                    log::warn!("PipeWire error on object {id} (seq {seq}, {res}): {message}");
                    // The core reports -EPIPE when the server connection is lost.
                    if id == PW_ID_CORE && res == -libc::EPIPE {
                        log::error!("lost the connection to PipeWire");
                        mainloop.quit();
                    }
                }
            })
            .register()
    };

    let _registry_listener = {
        let (engine, engine_remove, registry_ref) =
            (engine.clone(), engine.clone(), registry.downgrade());
        registry
            .add_listener_local()
            .global(move |global| {
                if let Some(registry) = registry_ref.upgrade() {
                    engine.on_global(&registry, global);
                }
            })
            .global_remove(move |id| {
                engine_remove.sink_watchers.borrow_mut().remove(&id);
                engine_remove.card_watchers.borrow_mut().remove(&id);
                if engine_remove.graph.borrow_mut().remove(id) {
                    engine_remove.scheduler.request();
                }
            })
            .register()
    };

    let _commands = {
        let (engine, quit_loop) = (engine.clone(), mainloop.clone());
        receiver.attach(mainloop.loop_(), move |command| match command {
            // Ignored once teardown has started.
            _ if engine.shutdown.get().is_some() => {}
            Command::SetProfile(kind, profile) => {
                engine
                    .pipelines
                    .borrow_mut()
                    .get_mut(kind)
                    .set_profile(*profile);
            }
            Command::SetDevice(kind, device) => {
                engine
                    .pipelines
                    .borrow_mut()
                    .get_mut(kind)
                    .set_device(device);
                engine.scheduler.request();
            }
            Command::SetEnabled(kind, enabled) => {
                engine
                    .pipelines
                    .borrow_mut()
                    .get_mut(kind)
                    .set_enabled(enabled);
                engine.scheduler.request();
            }
            Command::ListenToInput(listen) => {
                engine.tap.borrow_mut().set_wanted(listen);
                engine.scheduler.request();
            }
            Command::Shutdown => {
                log::info!("shutting down");
                {
                    let (defaults, metadata) = (engine.defaults.borrow(), engine.metadata.borrow());
                    let metadata = metadata.as_ref().map(|m| &m.proxy);
                    engine
                        .pipelines
                        .borrow_mut()
                        .for_each(|p| p.teardown_links(&defaults, metadata));
                    engine.tap.borrow_mut().teardown_links();
                }
                engine.sync_shutdown(Shutdown::Unlinked, &quit_loop);
            }
        })
    };

    scheduler.request();
    mainloop.run();
    events(Event::Stopped);
    Ok(())
}

impl Engine {
    /// Enters a teardown stage once the server has processed everything
    /// sent so far. Quits immediately if the server cannot be reached.
    fn sync_shutdown(&self, stage: Shutdown, mainloop: &MainLoopRc) {
        match self.scheduler.core.sync(0) {
            Ok(seq) => self.shutdown.set(Some((stage, seq))),
            Err(e) => {
                log::error!("core sync failed: {e}");
                mainloop.quit();
            }
        }
    }

    /// Starts reconciling once the default metadata and the routes of the
    /// cards present at startup are known.
    fn check_ready(&self) {
        if !self.ready.get() && self.metadata_known.get() && self.card_syncs.borrow().is_empty() {
            self.ready.set(true);
            self.scheduler.request();
        }
    }

    fn reconcile(&self) {
        let (graph, defaults, metadata) = (
            self.graph.borrow(),
            self.defaults.borrow(),
            self.metadata.borrow(),
        );
        let metadata = metadata.as_ref().map(|m| &m.proxy);
        let mut pipelines = self.pipelines.borrow_mut();
        pipelines.for_each(|p| p.reconcile(&graph, &defaults, metadata));
        let (source, chain) = (pipelines.input.source(&graph), pipelines.output.chain_id());
        self.tap.borrow_mut().reconcile(&graph, source, chain);
    }

    fn on_global(self: &Rc<Self>, registry: &RegistryRc, global: &GlobalObject<&DictRef>) {
        let Some(props) = global.props else { return };
        let id = global.id;
        let mut graph = self.graph.borrow_mut();
        match global.type_ {
            ObjectType::Node => {
                let node = NodeInfo {
                    id,
                    name: props.get("node.name").unwrap_or_default().to_owned(),
                    description: props
                        .get("node.description")
                        .or_else(|| props.get("node.nick"))
                        .unwrap_or_default()
                        .to_owned(),
                    media_class: props.get("media.class").unwrap_or_default().to_owned(),
                    priority: props
                        .get("priority.session")
                        .and_then(|p| p.parse().ok())
                        .unwrap_or(0),
                    card: props.get("device.id").and_then(|d| d.parse().ok()),
                    profile_device: props
                        .get("card.profile.device")
                        .and_then(|d| d.parse().ok()),
                };
                // OxiTone Output too: its volume carries over when it is
                // re-created for a new layout.
                let watch = node.is_sink();
                graph.insert_node(node);
                if watch {
                    drop(graph);
                    self.watch_sink(registry, global);
                }
            }
            ObjectType::Port => {
                let (Some(node), Some(direction)) = (
                    props.get("node.id").and_then(|n| n.parse().ok()),
                    match props.get("port.direction") {
                        Some("in") => Some(PortDirection::In),
                        Some("out") => Some(PortDirection::Out),
                        _ => None,
                    },
                ) else {
                    return;
                };
                graph.insert_port(PortInfo {
                    id,
                    node,
                    index: props
                        .get("port.id")
                        .and_then(|p| p.parse().ok())
                        .unwrap_or(id),
                    direction,
                    channel: props.get("audio.channel").map(str::to_owned),
                    monitor: props.get("port.monitor") == Some("true"),
                });
            }
            ObjectType::Link => {
                let (Some(output_port), Some(input_port)) = (
                    props.get("link.output.port").and_then(|p| p.parse().ok()),
                    props.get("link.input.port").and_then(|p| p.parse().ok()),
                ) else {
                    return;
                };
                graph.insert_link(LinkInfo {
                    id,
                    output_port,
                    input_port,
                });
            }
            ObjectType::Device if props.get("media.class") == Some("Audio/Device") => {
                let name = props.get("device.name").unwrap_or_default().to_owned();
                graph.insert_card(id, name);
                drop(graph);
                self.watch_card(registry, global);
            }
            ObjectType::Metadata if props.get("metadata.name") == Some("default") => {
                drop(graph);
                self.bind_default_metadata(registry, global);
            }
            _ => return,
        }
        self.scheduler.request();
    }

    /// Follows a sink's volume: the output pipeline cancels a device's, so
    /// that OxiTone's own volume is the only one that counts while it is on.
    fn watch_sink(self: &Rc<Self>, registry: &RegistryRc, global: &GlobalObject<&DictRef>) {
        let id = global.id;
        let proxy: Node = match registry.bind(global) {
            Ok(p) => p,
            Err(e) => {
                log::warn!("cannot follow the volume of node {id}: {e}");
                return;
            }
        };
        let engine = Rc::downgrade(self);
        let listener = proxy
            .add_listener_local()
            .param(move |_, _, _, _, param| {
                let (Some(engine), Some(gain)) = (
                    engine.upgrade(),
                    param.and_then(|p| volume::gain_of(p.as_bytes())),
                ) else {
                    return;
                };
                if engine.graph.borrow_mut().set_volume(id, gain) {
                    engine.scheduler.request();
                }
            })
            .register();
        proxy.subscribe_params(&[ParamType::Props]);
        match self.scheduler.core.sync(0) {
            Ok(seq) => self.sink_syncs.borrow_mut().push((seq, id)),
            Err(e) => log::warn!("core sync failed: {e}"),
        }
        self.sink_watchers.borrow_mut().insert(
            id,
            SinkWatcher {
                _listener: listener,
                _proxy: proxy,
            },
        );
    }

    /// Follows which of a card's routes are plugged in, so that following
    /// the active device skips an unplugged headphone jack, and what its
    /// active profile provides, so that it follows a profile change to the
    /// card's new device.
    fn watch_card(self: &Rc<Self>, registry: &RegistryRc, global: &GlobalObject<&DictRef>) {
        let id = global.id;
        let proxy: DeviceProxy = match registry.bind(global) {
            Ok(p) => p,
            Err(e) => {
                log::warn!("cannot follow card {id}: {e}");
                return;
            }
        };
        let engine = Rc::downgrade(self);
        let listener = proxy
            .add_listener_local()
            .param(move |_, kind, _, _, param| {
                let (Some(engine), Some(param)) = (engine.upgrade(), param) else {
                    return;
                };
                let mut graph = engine.graph.borrow_mut();
                let changed = match kind {
                    ParamType::Route => card::availability_of(param.as_bytes()).is_some_and(
                        |(profile_device, available)| {
                            graph.set_route_available(id, profile_device, available)
                        },
                    ),
                    ParamType::Profile => card::profile_classes(param.as_bytes())
                        .is_some_and(|classes| graph.set_card_classes(id, classes)),
                    _ => false,
                };
                drop(graph);
                if changed {
                    engine.scheduler.request();
                }
            })
            .register();
        proxy.subscribe_params(&[ParamType::Route, ParamType::Profile]);
        if !self.ready.get() {
            match self.scheduler.core.sync(0) {
                Ok(seq) => self.card_syncs.borrow_mut().push(seq),
                Err(e) => log::warn!("core sync failed: {e}"),
            }
        }
        self.card_watchers.borrow_mut().insert(
            id,
            CardWatcher {
                _listener: listener,
                _proxy: proxy,
            },
        );
    }

    fn bind_default_metadata(
        self: &Rc<Self>,
        registry: &RegistryRc,
        global: &GlobalObject<&DictRef>,
    ) {
        let proxy: Metadata = match registry.bind(global) {
            Ok(p) => p,
            Err(e) => {
                log::error!("cannot bind default metadata: {e}");
                return;
            }
        };
        let engine = Rc::downgrade(self);
        let listener = proxy
            .add_listener_local()
            .property(move |subject, key, _type, value| {
                let Some(engine) = engine.upgrade() else {
                    return 0;
                };
                if subject != 0 {
                    return 0;
                }
                if engine.defaults.borrow_mut().update(key, value) {
                    engine.scheduler.request();
                }
                0
            })
            .register();
        *self.metadata.borrow_mut() = Some(DefaultMetadata {
            proxy,
            _listener: listener,
        });
        match self.scheduler.core.sync(0) {
            Ok(seq) => self.metadata_sync.set(Some(seq)),
            Err(e) => log::error!("core sync failed: {e}"),
        }
    }
}
