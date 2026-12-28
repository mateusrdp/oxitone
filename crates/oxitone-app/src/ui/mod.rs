//! The Slint UI. It owns the main thread and the model the user edits: the
//! active profile and the application state. Edits go to the PipeWire
//! thread through [`EngineHandle`] and to disk through the debounced
//! [`Saver`]; engine events come back through
//! `slint::invoke_from_event_loop`. Nothing polls: the window renders only
//! when a property it shows changes.

mod curves;
mod edits;
mod events;
mod history;
mod plugins;
mod profiles;
mod push;
mod shell;
mod state;
mod transfer;
mod visualizer;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use oxitone_core::{
    AppState, ChosenDevice, DeviceSelection, Follow, Grouping, Meters, PipelineKind, Plugin,
    Profile, Registry, Saver, Scope,
};
use oxitone_pw::{EngineHandle, Event};
use oxitone_recorder::Recorder;
use oxitone_stems::{Notice, StemHost};
use slint::{ComponentHandle, SharedString};

use crate::autostart::Autostart;
use curves::CurveSet;
use history::History;
use plugins::recorder::RecorderView;
use plugins::stem_removal::StemRemovalView;
use plugins::{Editor, PluginUi};
use push::string_model;
use state::{Model, PipelineModel, Target};
use visualizer::Visualizer;

slint::include_modules!();

/// Tabs in the window's order.
const TABS: [PipelineKind; 2] = [PipelineKind::Output, PipelineKind::Input];
/// Assumed until the engine reports the graph's rate.
const DEFAULT_RATE: f64 = 48_000.0;
const GROUPINGS: [Grouping; 3] = [Grouping::Linked, Grouping::Roles, Grouping::Individual];
/// The device selector's first entries, before the devices.
const FOLLOW_ENTRIES: [(&str, Follow); 2] = [
    ("Follow active device", Follow::Active),
    ("Follow system default", Follow::Default),
];

/// A pipeline's profiles at start-up.
pub struct PipelineStart {
    pub profiles: Vec<String>,
    pub profile_name: String,
    pub profile: Profile,
}

/// Everything the UI needs at start-up.
pub struct Context {
    pub registry: Arc<Registry>,
    pub saver: Saver,
    pub state: AppState,
    pub output: PipelineStart,
    pub input: PipelineStart,
    pub engine: EngineHandle,
    /// Meter values of each pipeline, by `PipelineKind::index`.
    pub meters: [Arc<Meters>; 2],
    /// What each pipeline sends out, in the same order.
    pub scopes: [Arc<Scope>; 2],
    /// Start with the window hidden: `--hidden` or the setting.
    pub start_hidden: bool,
    /// Whether a tray host is on the bus at start.
    pub tray_host: bool,
    pub autostart: Autostart,
    pub stems: Arc<StemHost>,
    /// Where each separation model is or will be.
    pub models: HashMap<oxitone_stems::Model, PathBuf>,
    pub recorder: Arc<Recorder>,
}

thread_local! {
    // The UI state lives on the Slint thread. Engine events and saver errors
    // arrive through `invoke_from_event_loop`, whose closures must be `Send`,
    // so they reach the state through this slot instead of capturing it.
    static APP: RefCell<Option<Rc<App>>> = const { RefCell::new(None) };
}

fn with_app(f: impl FnOnce(&Rc<App>)) {
    if let Some(app) = APP.with(|slot| slot.borrow().clone()) {
        f(&app);
    }
}

/// Delivers an engine event to the UI thread. Called on the PipeWire thread.
pub fn post_event(event: Event) {
    log::debug!("event {event:?}");
    if let Err(e) = slint::invoke_from_event_loop(move || with_app(|app| app.on_event(event))) {
        log::debug!("dropped engine event: {e}");
    }
}

/// Shows the window, or raises it. Callable from any thread.
pub fn activate() {
    if let Err(e) = slint::invoke_from_event_loop(|| with_app(|app| app.show_window())) {
        log::warn!("cannot show the window: {e}");
    }
}

/// Shows an error in the window. Callable from any thread.
pub fn post_error(message: String) {
    let _ = slint::invoke_from_event_loop(move || with_app(|app| app.show_message(&message)));
}

/// Delivers what stem removal reports. Callable from any thread.
pub fn post_stems(notice: Notice) {
    let _ = slint::invoke_from_event_loop(move || with_app(|app| app.on_stems(notice)));
}

/// Delivers the progress of a model's download. Callable from any thread.
pub fn post_download(model: oxitone_stems::Model, progress: crate::model::Progress) {
    let _ = slint::invoke_from_event_loop(move || {
        with_app(|app| app.with_window(|window| app.stems.on_download(window, model, progress)));
    });
}

/// Shows what the recorder does. Callable from any thread.
pub fn post_recorder() {
    let _ = slint::invoke_from_event_loop(|| with_app(|app| app.on_recorder()));
}

/// Reports whether a tray host is on the bus. Callable from any thread.
pub fn post_tray_host(available: bool) {
    let _ = slint::invoke_from_event_loop(move || with_app(|app| app.set_tray_host(available)));
}

/// Shows the window and runs the event loop until it is quit (the window
/// only hides). Returns the engine handle for shutdown, whatever the outcome;
/// pending saves are written before this returns.
pub fn run(
    window: MainWindow,
    tray: Tray,
    context: Context,
) -> (EngineHandle, Result<(), slint::PlatformError>) {
    let (start_hidden, tray_host) = (context.start_hidden, context.tray_host);
    let app = App::new(&window, tray, context);
    APP.with(|slot| *slot.borrow_mut() = Some(app.clone()));
    app.restore_geometry(&window);
    if !start_hidden {
        app.show_window();
    } else if !tray_host && !app.model.borrow().state.tray_seen {
        // Hidden with no tray, the window could only come back by
        // launching OxiTone again.
        log::warn!("no system tray: showing the window although it should start hidden");
        app.show_window();
    } else if !tray_host {
        // At login the panel registers its tray after autostart apps start.
        log::info!("starting hidden: waiting for the system tray that the last run had");
    }
    if tray_host {
        app.note_tray_seen();
    }
    let result = slint::run_event_loop_until_quit();
    app.end_tray_record();
    // A hidden window saved its geometry when it hid.
    if app.is_window_shown() {
        app.save_geometry(&window);
        let _ = window.hide();
    }
    APP.with(|slot| slot.borrow_mut().take());
    let engine = app.engine.take().expect("the engine is taken only here");
    // Callbacks hold weak references, so this drops the app and with it the
    // saver, which writes everything pending.
    drop(app);
    (engine, result)
}

pub struct App {
    window: slint::Weak<MainWindow>,
    registry: Arc<Registry>,
    saver: Saver,
    /// Taken when the event loop ends, for shutdown.
    engine: RefCell<Option<EngineHandle>>,
    model: RefCell<Model>,
    /// Plugin views, aligned with the registry; `None` for plugins without
    /// a view.
    views: Vec<Option<Box<dyn PluginUi>>>,
    /// Also in `views`; it is told what the engine does.
    stems: Rc<StemRemovalView>,
    /// Also in `views`; it is told how a recording goes.
    recorder: Rc<RecorderView>,
    curves: RefCell<CurveSet>,
    meters: [Arc<Meters>; 2],
    scopes: [Arc<Scope>; 2],
    visualizer: RefCell<Visualizer>,
    tray: Tray,
    autostart: Autostart,
}

impl App {
    fn new(window: &MainWindow, tray: Tray, context: Context) -> Rc<App> {
        let mut views: Vec<Option<Box<dyn PluginUi>>> =
            context.registry.iter().map(|_| None).collect();
        let stems = Rc::new(StemRemovalView::new(context.stems, context.models));
        let recorder = Rc::new(RecorderView::new(context.recorder));
        for view in plugins::all(stems.clone(), recorder.clone()) {
            match context
                .registry
                .iter()
                .position(|p| p.info().id == view.id())
            {
                Some(index) => views[index] = Some(view),
                None => log::warn!("view for unknown plugin {}", view.id()),
            }
        }
        let model = Model {
            state: context.state,
            tab: PipelineKind::Output,
            output: PipelineModel::new(context.output, &context.registry, PipelineKind::Output),
            input: PipelineModel::new(context.input, &context.registry, PipelineKind::Input),
            tray_host: context.tray_host,
            tray_seen_this_run: false,
        };
        let app = Rc::new(App {
            window: window.as_weak(),
            curves: RefCell::new(CurveSet::new(&context.registry, DEFAULT_RATE)),
            meters: context.meters,
            scopes: context.scopes,
            visualizer: RefCell::default(),
            registry: context.registry,
            saver: context.saver,
            engine: RefCell::new(Some(context.engine)),
            model: RefCell::new(model),
            views,
            stems,
            recorder,
            tray,
            autostart: context.autostart,
        });
        app.bind(window);
        app.bind_shell(window);
        app.bind_visualizer(window);
        app.count_frames(window);
        app.tray.set_host_available(app.model.borrow().tray_host);
        app.push_all(window);
        for kind in TABS {
            app.push_tray_pipeline(kind);
            app.push_tray_profiles(kind);
        }
        app
    }

    // ---- wiring ---------------------------------------------------------

    fn handler0(self: &Rc<Self>, f: impl Fn(&App) + 'static) -> impl Fn() + 'static {
        let weak = Rc::downgrade(self);
        move || {
            if let Some(app) = weak.upgrade() {
                f(&app);
            }
        }
    }

    fn handler1<A>(self: &Rc<Self>, f: impl Fn(&App, A) + 'static) -> impl Fn(A) + 'static {
        let weak = Rc::downgrade(self);
        move |a| {
            if let Some(app) = weak.upgrade() {
                f(&app, a);
            }
        }
    }

    fn handler2<A, B>(
        self: &Rc<Self>,
        f: impl Fn(&App, A, B) + 'static,
    ) -> impl Fn(A, B) + 'static {
        let weak = Rc::downgrade(self);
        move |a, b| {
            if let Some(app) = weak.upgrade() {
                f(&app, a, b);
            }
        }
    }

    fn bind(self: &Rc<Self>, window: &MainWindow) {
        let app = Rc::downgrade(self);
        window
            .global::<Live>()
            .on_read(move |slot, _tick| app.upgrade().map_or(0.0, |app| app.read_meter(slot)));
        let host = window.global::<Host>();
        host.on_select_tab(self.handler1(App::select_tab));
        host.on_set_enabled(self.handler1(|app, enabled| app.set_enabled(app.tab(), enabled)));
        host.on_select_device(self.handler1(App::select_device));
        host.on_select_profile(self.handler1(|app, index| app.select_profile(app.tab(), index)));
        host.on_create_profile(self.handler1(|app, name: SharedString| app.create_profile(&name)));
        host.on_rename_profile(self.handler1(|app, name: SharedString| app.rename_profile(&name)));
        host.on_duplicate_profile(
            self.handler1(|app, name: SharedString| app.duplicate_profile(&name)),
        );
        host.on_delete_profile(self.handler0(App::delete_profile));
        host.on_select_plugin(self.handler1(App::select_plugin));
        host.on_set_bypassed(self.handler2(App::set_bypassed));
        host.on_move_plugin(self.handler2(App::move_plugin));
        host.on_set_hide_bypassed(self.handler1(App::set_hide_bypassed));
        host.on_set_grouping(self.handler1(App::set_grouping));
        host.on_select_group(self.handler1(App::select_group));
        host.on_dismiss_message(self.handler0(|app| app.show_message("")));
        host.on_undo(self.handler0(|app| app.step_history(History::undo)));
        host.on_redo(self.handler0(|app| app.step_history(History::redo)));

        let curves = window.global::<Curves>();
        curves.set_min_freq(curves::MIN_FREQ as f32);
        curves.set_max_freq(curves::MAX_FREQ as f32);
        curves.set_db_range(curves::DB_RANGE as f32);
        curves.on_resized(self.handler2(App::resize_curves));

        for (index, view) in self.views.iter().enumerate() {
            if let Some(view) = view {
                view.bind(window, Editor::new(Rc::downgrade(self), index));
            }
        }
    }

    /// Logs every rendered frame (`RUST_LOG=oxitone::render=debug`), which
    /// shows that an idle or hidden window renders nothing.
    fn count_frames(&self, window: &MainWindow) {
        let frames = Cell::new(0u64);
        let result = window.window().set_rendering_notifier(move |state, _| {
            if let slint::RenderingState::AfterRendering = state {
                frames.set(frames.get() + 1);
                log::debug!(target: "oxitone::render", "frame {}", frames.get());
            }
        });
        if let Err(e) = result {
            log::debug!("no frame counter with this renderer: {e}");
        }
    }

    fn with_window(&self, f: impl FnOnce(&MainWindow)) {
        if let Some(window) = self.window.upgrade() {
            f(&window);
        }
    }

    /// Value `slot` of the selected plugin in the shown pipeline. Called
    /// once per frame per meter on the Slint thread: a borrow and one
    /// relaxed atomic load.
    fn read_meter(&self, slot: i32) -> f32 {
        let Ok(model) = self.model.try_borrow() else {
            return 0.0;
        };
        let current = model.current();
        current.selected_plugin.map_or(0.0, |selected| {
            self.meters[model.tab.index()].read(selected, slot as usize)
        })
    }

    /// Runs `f` with the window if it shows pipeline `kind`.
    fn with_tab(&self, kind: PipelineKind, f: impl FnOnce(&MainWindow)) {
        if self.tab() == kind {
            self.with_window(f);
        }
    }

    fn tab(&self) -> PipelineKind {
        self.model.borrow().tab
    }

    fn plugin(&self, index: usize) -> Option<&dyn Plugin> {
        self.registry.iter().nth(index)
    }

    /// Registry indices of the plugins in the list, row by row: the current
    /// tab's processing order, without bypassed plugins if they are hidden.
    /// Everything else addresses plugins by registry index.
    fn rows(&self) -> Vec<usize> {
        let model = self.model.borrow();
        let current = model.current();
        let mut order = current.profile.chain_order(&self.registry, model.tab);
        if model.state.hide_bypassed {
            // The selected plugin stays, so bypassing it doesn't pull its
            // row away; it goes once another plugin is selected.
            order.retain(|&index| {
                current.selected_plugin == Some(index)
                    || self
                        .plugin(index)
                        .is_some_and(|p| !current.profile.is_bypassed(p))
            });
        }
        order
    }

    /// The registry index of the plugin in list row `row`.
    fn row_plugin(&self, row: i32) -> Option<usize> {
        let row = usize::try_from(row).ok()?;
        self.rows().get(row).copied()
    }

    pub fn show_message(&self, message: &str) {
        self.with_window(|window| window.global::<Host>().set_message(message.into()));
    }

    fn with_engine(&self, f: impl FnOnce(&EngineHandle) -> Result<(), oxitone_pw::Error>) {
        if let Some(engine) = self.engine.borrow().as_ref()
            && let Err(e) = f(engine)
        {
            log::error!("{e}");
        }
    }

    /// Applies pipeline `kind`'s changed profile to the engine and the
    /// saver, and shows whether it can be undone.
    fn commit_profile(&self, kind: PipelineKind) {
        {
            let model = self.model.borrow();
            let pipeline = model.pipeline(kind);
            self.with_engine(|engine| engine.set_profile(kind, pipeline.profile.clone()));
            self.saver.save_profile(
                kind,
                pipeline.profile_name.clone(),
                pipeline.profile.clone(),
            );
        }
        self.with_tab(kind, |window| self.push_history(window));
    }

    fn save_state(&self) {
        self.saver.save_state(self.model.borrow().state.clone());
    }

    // ---- host actions ---------------------------------------------------

    /// Switches what the window shows and edits to another pipeline.
    fn select_tab(&self, index: i32) {
        let Some(&kind) = usize::try_from(index).ok().and_then(|i| TABS.get(i)) else {
            return;
        };
        if std::mem::replace(&mut self.model.borrow_mut().tab, kind) != kind {
            self.model.borrow_mut().current_mut().select_first_enabled();
            self.watch_scopes(self.is_window_shown());
            self.with_window(|window| self.push_all(window));
        }
    }

    /// Turns a pipeline on or off, from the window or the tray.
    fn set_enabled(&self, kind: PipelineKind, enabled: bool) {
        self.model.borrow_mut().state.pipeline_mut(kind).enabled = enabled;
        self.with_engine(|engine| engine.set_enabled(kind, enabled));
        self.save_state();
        self.with_tab(kind, |window| self.push_pipeline(window));
        self.push_tray_pipeline(kind);
    }

    fn select_device(&self, index: i32) {
        let (kind, device) = {
            let mut model = self.model.borrow_mut();
            let kind = model.tab;
            let Ok(index) = usize::try_from(index) else {
                return;
            };
            let device = match FOLLOW_ENTRIES.get(index) {
                Some((_, follow)) => DeviceSelection::Follow(*follow),
                None => match model.current().devices.get(index - FOLLOW_ENTRIES.len()) {
                    Some(d) => DeviceSelection::Device(ChosenDevice {
                        name: d.name.clone(),
                        card: d.card.clone(),
                        description: Some(d.description.clone()),
                    }),
                    // The "not connected" entry keeps the chosen device.
                    None => return,
                },
            };
            model.state.pipeline_mut(kind).set_selection(device.clone());
            (kind, device)
        };
        self.with_engine(|engine| engine.set_device(kind, device));
        self.save_state();
        self.with_window(|window| self.push_devices(window));
    }

    fn select_plugin(&self, row: i32) {
        let Some(index) = self.row_plugin(row) else {
            return;
        };
        self.model.borrow_mut().current_mut().selected_plugin = Some(index);
        // With bypassed plugins hidden, the previous selection may leave
        // the list.
        self.with_window(|window| self.push_plugins(window));
        self.render_curves();
        self.show_plugin(index);
    }

    fn set_bypassed(&self, row: i32, bypassed: bool) {
        let Some(plugin) = self.row_plugin(row).and_then(|i| self.plugin(i)) else {
            return;
        };
        let kind = self.tab();
        {
            let mut model = self.model.borrow_mut();
            let current = model.current_mut();
            let before = current.profile.clone();
            let result = current
                .profile
                .set_bypassed(&self.registry, plugin.info().id, bypassed);
            if let Err(e) = result {
                log::error!("cannot bypass {}: {e}", plugin.info().id);
                return;
            }
            if current.profile != before {
                current.history.push(before, None);
            }
        }
        self.commit_profile(kind);
        self.with_window(|window| self.push_plugins(window));
        self.render_curves();
    }

    /// Moves the plugin in list row `from` to the place of the one in row
    /// `to`. The running chain crossfades to the new order.
    fn move_plugin(&self, from: i32, to: i32) {
        let (Some(moved), Some(target)) = (self.row_plugin(from), self.row_plugin(to)) else {
            return;
        };
        let kind = {
            let mut model = self.model.borrow_mut();
            let kind = model.tab;
            let current = model.current_mut();
            let order = current.profile.chain_order(&self.registry, kind);
            let position = |index| order.iter().position(|&i| i == index);
            let (Some(from), Some(to)) = (position(moved), position(target)) else {
                return;
            };
            let before = current.profile.clone();
            current.profile.move_plugin(&self.registry, kind, from, to);
            if current.profile == before {
                return;
            }
            current.history.push(before, None);
            kind
        };
        self.commit_profile(kind);
        self.with_window(|window| self.push_plugins(window));
    }

    fn set_hide_bypassed(&self, hide: bool) {
        self.model.borrow_mut().state.hide_bypassed = hide;
        self.save_state();
        self.with_window(|window| self.push_plugins(window));
    }

    fn set_grouping(&self, index: i32) {
        let Some(&grouping) = usize::try_from(index).ok().and_then(|i| GROUPINGS.get(i)) else {
            return;
        };
        let kind = {
            let mut model = self.model.borrow_mut();
            let kind = model.tab;
            let current = model.current_mut();
            if current.layout.is_empty() || current.profile.grouping() == grouping {
                return;
            }
            let layout = current.layout.clone();
            current.history.push(current.profile.clone(), None);
            current.profile.set_grouping(grouping, &layout);
            current.group = 0;
            current.regroup();
            kind
        };
        self.commit_profile(kind);
        self.with_window(|window| self.push_groups(window));
        self.refresh_plugin_state();
    }

    fn select_group(&self, index: i32) {
        let Ok(index) = usize::try_from(index) else {
            return;
        };
        {
            let mut model = self.model.borrow_mut();
            let current = model.current_mut();
            if index >= current.groups.keys.len() {
                return;
            }
            current.group = index;
        }
        self.refresh_plugin_state();
    }

    /// Undoes or redoes one step of the current tab's profile.
    fn step_history(&self, step: fn(&mut History, &Profile) -> Option<Profile>) {
        let kind = {
            let mut model = self.model.borrow_mut();
            let kind = model.tab;
            let current = model.current_mut();
            let Some(profile) = step(&mut current.history, &current.profile) else {
                return;
            };
            current.profile = profile;
            current.regroup();
            kind
        };
        self.commit_profile(kind);
        self.with_window(|window| {
            self.push_plugins(window);
            self.push_groups(window);
        });
        self.refresh_plugin_state();
    }

    /// Makes the next adjustment of the current tab start a new undo step.
    fn checkpoint(&self) {
        self.model.borrow_mut().current_mut().history.checkpoint();
    }
}
