//! The PipeWire thread: main loop, registry and metadata tracking, and the
//! typed command/event channels to the rest of the application.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::thread::JoinHandle;

use pipewire::core::{CoreRc, PW_ID_CORE};
use pipewire::metadata::{Metadata, MetadataListener};
use pipewire::registry::{GlobalObject, RegistryRc};
use pipewire::spa::utils::dict::DictRef;
use pipewire::spa::utils::result::AsyncSeq;
use pipewire::types::ObjectType;
use pipewire::{channel, context::ContextRc, main_loop::MainLoopRc};

use oxitone_core::{ChainController, ChannelLayout, Profile, Registry};

use crate::Error;
use crate::graph::{Graph, LinkInfo, NodeInfo, PortDirection, PortInfo};
use crate::pipeline::{Defaults, OutputPipeline, parse_default_name};

/// Requests from the application to the PipeWire thread.
#[derive(Debug)]
pub enum Command {
    /// Apply a profile to the output pipeline.
    SetProfile(Box<Profile>),
    /// Remove every OxiTone object, restore the default device and stop.
    Shutdown,
}

/// Notifications from the PipeWire thread, delivered through the callback
/// given to [`spawn`] (on the PipeWire thread; forward, don't block).
#[derive(Debug, Clone)]
pub enum Event {
    OutputDevice {
        name: String,
        description: String,
        layout: ChannelLayout,
    },
    Stopped,
}

/// Handle to the running PipeWire thread.
pub struct EngineHandle {
    commands: channel::Sender<Command>,
    thread: JoinHandle<Result<(), Error>>,
}

impl EngineHandle {
    /// Applies a profile to the output pipeline. Changed plugins crossfade
    /// to their new settings.
    pub fn set_profile(&self, profile: Profile) -> Result<(), Error> {
        self.commands
            .send(Command::SetProfile(Box::new(profile)))
            .map_err(|_| Error::Stopped)
    }

    /// Tears the graph down cleanly and waits for the thread to finish.
    pub fn shutdown(self) -> Result<(), Error> {
        // A send error means the thread already ended; join reports why.
        let _ = self.commands.send(Command::Shutdown);
        self.thread.join().map_err(|_| Error::ThreadPanicked)?
    }
}

/// Starts the PipeWire thread, running the registry's plugins with
/// `profile` on the output pipeline.
pub fn spawn(
    registry: Arc<Registry>,
    profile: Profile,
    events: impl Fn(Event) + Send + 'static,
) -> EngineHandle {
    let (commands, receiver) = channel::channel();
    let controller = ChainController::new(registry, profile);
    let thread = std::thread::Builder::new()
        .name("oxitone-pw".into())
        .spawn(move || run(receiver, controller, Rc::new(events)))
        .expect("spawning the PipeWire thread");
    EngineHandle { commands, thread }
}

/// Coalesces bursts of graph changes into one reconciliation: the first
/// change sends a core sync, and reconciliation runs when the server answers
/// it, by which time every event queued before the sync has been handled.
pub struct Scheduler {
    core: CoreRc,
    pending: Cell<Option<AsyncSeq>>,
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

/// State shared by the main-loop callbacks. Callbacks only record changes
/// and request a reconciliation; the graph is modified in one place.
struct Engine {
    graph: RefCell<Graph>,
    defaults: RefCell<Defaults>,
    metadata: RefCell<Option<DefaultMetadata>>,
    pipeline: RefCell<OutputPipeline>,
    scheduler: Rc<Scheduler>,
    /// Set once the initial registry contents and default-device metadata
    /// are known, so the first reconciliation targets the right device.
    ready: Cell<bool>,
    /// Sync sent right after binding the default metadata; its reply means
    /// the initial properties have arrived.
    metadata_sync: Cell<Option<AsyncSeq>>,
    shutdown: Cell<Option<(Shutdown, AsyncSeq)>>,
}

/// Teardown runs in stages, each confirmed by a server roundtrip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shutdown {
    Unlinked,
    ChainRemoved,
    SinkRemoved,
}

fn run(
    receiver: channel::Receiver<Command>,
    controller: ChainController,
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
    });
    let engine = Rc::new(Engine {
        graph: RefCell::default(),
        defaults: RefCell::default(),
        metadata: RefCell::new(None),
        pipeline: RefCell::new(OutputPipeline::new(
            core.clone(),
            scheduler.clone(),
            events.clone(),
            controller,
        )),
        scheduler: scheduler.clone(),
        ready: Cell::new(false),
        metadata_sync: Cell::new(None),
        shutdown: Cell::new(None),
    });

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
                        engine.pipeline.borrow_mut().teardown_chain();
                        engine.sync_shutdown(Shutdown::ChainRemoved, &mainloop);
                        return;
                    }
                    Some((Shutdown::ChainRemoved, s)) if s == seq => {
                        engine.pipeline.borrow_mut().teardown_sink();
                        engine.sync_shutdown(Shutdown::SinkRemoved, &mainloop);
                        return;
                    }
                    Some((Shutdown::SinkRemoved, s)) if s == seq => {
                        mainloop.quit();
                        return;
                    }
                    // Ignore late replies while tearing down.
                    Some(_) => return,
                    None => {}
                }
                if engine.metadata_sync.get() == Some(seq) {
                    engine.metadata_sync.set(None);
                    engine.ready.set(true);
                    engine.scheduler.request();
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
                if engine_remove.graph.borrow_mut().remove(id) {
                    engine_remove.scheduler.request();
                }
            })
            .register()
    };

    let _commands = {
        let (engine, quit_loop) = (engine.clone(), mainloop.clone());
        receiver.attach(mainloop.loop_(), move |command| match command {
            Command::SetProfile(profile) => {
                if engine.shutdown.get().is_none() {
                    engine.pipeline.borrow_mut().set_profile(*profile);
                }
            }
            Command::Shutdown => {
                log::info!("shutting down");
                engine
                    .pipeline
                    .borrow_mut()
                    .teardown_links(engine.metadata.borrow().as_ref().map(|m| &m.proxy));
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

    fn reconcile(&self) {
        let metadata = self.metadata.borrow();
        self.pipeline.borrow_mut().reconcile(
            &self.graph.borrow(),
            &self.defaults.borrow(),
            metadata.as_ref().map(|m| &m.proxy),
        );
    }

    fn on_global(self: &Rc<Self>, registry: &RegistryRc, global: &GlobalObject<&DictRef>) {
        let Some(props) = global.props else { return };
        let id = global.id;
        let mut graph = self.graph.borrow_mut();
        match global.type_ {
            ObjectType::Node => graph.insert_node(NodeInfo {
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
            }),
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
            ObjectType::Metadata if props.get("metadata.name") == Some("default") => {
                drop(graph);
                self.bind_default_metadata(registry, global);
            }
            _ => return,
        }
        self.scheduler.request();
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
                let mut defaults = engine.defaults.borrow_mut();
                match key {
                    Some("default.audio.sink") => defaults.sink = parse_default_name(value),
                    Some("default.configured.audio.sink") => {
                        defaults.configured_sink = parse_default_name(value)
                    }
                    // A null key clears every property.
                    None => *defaults = Defaults::default(),
                    _ => return 0,
                }
                engine.scheduler.request();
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
