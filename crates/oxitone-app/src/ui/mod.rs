//! The Slint UI. It owns the main thread and the model the user edits: the
//! active profile and the application state. Edits go to the PipeWire
//! thread through [`EngineHandle`] and to disk through the debounced
//! [`Saver`]; engine events come back through
//! `slint::invoke_from_event_loop`. Nothing polls: the window renders only
//! when a property it shows changes.

mod curves;
mod history;
mod plugins;
mod shell;
// Host support for dynamics plugins; the first user is the test probe.
#[cfg_attr(not(feature = "test-plugins"), allow(dead_code))]
mod transfer;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use oxitone_core::groups::ALL;
use oxitone_core::{
    AppState, ChannelGroups, ChannelLayout, ChosenDevice, DeviceSelection, Follow, Grouping,
    Meters, PipelineKind, Plugin, PluginSettings, Profile, Registry, Saver,
};
use oxitone_pw::{Device, EngineHandle, Event};
use oxitone_stems::{Notice, StemHost, StemSettings, StemsPlugin};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::autostart::Autostart;
use curves::CurveSet;
use history::{Control, EditKey, History};
use plugins::stem_removal::StemRemovalView;
use plugins::{Editor, PluginUi};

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
    /// Start with the window hidden: `--hidden` or the setting.
    pub start_hidden: bool,
    /// Whether a tray host is on the bus at start.
    pub tray_host: bool,
    pub autostart: Autostart,
    pub stems: Arc<StemHost>,
    /// Where each separation model is or will be.
    pub models: HashMap<oxitone_stems::Model, PathBuf>,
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

/// What the UI keeps per pipeline. The two never share state, so curves,
/// views and edits cannot mix their settings.
struct PipelineModel {
    kind: PipelineKind,
    /// For the plugins' defaults in this pipeline.
    registry: Arc<Registry>,
    profiles: Vec<String>,
    profile_name: String,
    profile: Profile,
    /// Layout of the current device; empty until the engine reports it.
    layout: ChannelLayout,
    groups: ChannelGroups,
    /// Index of the edited group in `groups`.
    group: usize,
    devices: Vec<Device>,
    device_status: String,
    /// Catalogue index; `None` until a plugin is selected.
    selected_plugin: Option<usize>,
    /// The pipeline's sample rate, for its curves.
    rate: f64,
    /// Audio is flowing; meters animate only then.
    streaming: bool,
    history: History,
}

impl PipelineModel {
    fn new(start: PipelineStart, registry: &Arc<Registry>, kind: PipelineKind) -> Self {
        let mut model = PipelineModel {
            kind,
            registry: registry.clone(),
            profiles: start.profiles,
            profile_name: start.profile_name,
            profile: start.profile,
            layout: ChannelLayout::default(),
            groups: ChannelGroups {
                keys: Vec::new(),
                channel_group: Vec::new(),
            },
            group: 0,
            devices: Vec::new(),
            device_status: String::new(),
            selected_plugin: None,
            rate: DEFAULT_RATE,
            streaming: false,
            history: History::default(),
        };
        model.select_first_enabled();
        model.regroup();
        model
    }

    fn select_first_enabled(&mut self) {
        self.selected_plugin = first_enabled_plugin(&self.registry, &self.profile, self.kind);
    }

    fn regroup(&mut self) {
        self.groups = if self.layout.is_empty() {
            ChannelGroups {
                keys: vec![ALL.to_owned()],
                channel_group: Vec::new(),
            }
        } else {
            ChannelGroups::new(self.profile.grouping(), &self.layout)
        };
        self.group = self.group.min(self.groups.keys.len() - 1);
    }

    /// Settings of `plugin` for group `group`, through the group fallbacks,
    /// or the plugin's defaults.
    fn effective(&self, plugin: &dyn Plugin, group: usize) -> Box<dyn PluginSettings> {
        let resolved = if self.layout.is_empty() {
            self.profile.group_settings(plugin.info().id, ALL)
        } else {
            self.profile
                .resolve_groups(plugin, &self.groups, &self.layout)
                .get(group)
                .copied()
                .flatten()
        };
        resolved.map_or_else(
            || self.registry.default_settings(self.kind, plugin),
            |s| s.clone_box(),
        )
    }

    /// Settings of `plugin` for the edited group.
    fn shown(&self, plugin: &dyn Plugin) -> Box<dyn PluginSettings> {
        self.effective(plugin, self.group)
    }
}

/// A pipeline and channel group that a plugin edit applies to.
#[derive(Debug, Clone, PartialEq)]
pub struct Target {
    kind: PipelineKind,
    group: String,
}

struct Model {
    state: AppState,
    /// The pipeline the window shows and edits.
    tab: PipelineKind,
    output: PipelineModel,
    input: PipelineModel,
    tray_host: bool,
    /// A tray host was on the bus at some point during this run.
    tray_seen_this_run: bool,
}

impl Model {
    fn pipeline(&self, kind: PipelineKind) -> &PipelineModel {
        match kind {
            PipelineKind::Output => &self.output,
            PipelineKind::Input => &self.input,
        }
    }

    fn pipeline_mut(&mut self, kind: PipelineKind) -> &mut PipelineModel {
        match kind {
            PipelineKind::Output => &mut self.output,
            PipelineKind::Input => &mut self.input,
        }
    }

    fn current(&self) -> &PipelineModel {
        self.pipeline(self.tab)
    }

    fn current_mut(&mut self) -> &mut PipelineModel {
        self.pipeline_mut(self.tab)
    }

    /// The pipeline and group the window edits now.
    fn target(&self) -> Target {
        let current = self.current();
        Target {
            kind: self.tab,
            group: current.groups.keys[current.group].clone(),
        }
    }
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
    curves: RefCell<CurveSet>,
    meters: [Arc<Meters>; 2],
    tray: Tray,
    autostart: Autostart,
}

impl App {
    fn new(window: &MainWindow, tray: Tray, context: Context) -> Rc<App> {
        let mut views: Vec<Option<Box<dyn PluginUi>>> =
            context.registry.iter().map(|_| None).collect();
        let stems = Rc::new(StemRemovalView::new(context.stems, context.models));
        for view in plugins::all(stems.clone()) {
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
            registry: context.registry,
            saver: context.saver,
            engine: RefCell::new(Some(context.engine)),
            model: RefCell::new(model),
            views,
            stems,
            tray,
            autostart: context.autostart,
        });
        app.bind(window);
        app.bind_shell(window);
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

    /// Runs `f` with the window if it shows pipeline `kind`.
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

    // ---- pushing state to the view --------------------------------------

    /// Shows the current tab's pipeline in every host control and view.
    fn push_all(&self, window: &MainWindow) {
        let tab = self.tab();
        let index = TABS.iter().position(|&k| k == tab).unwrap_or(0);
        window.global::<Host>().set_tab(index as i32);
        self.push_pipeline(window);
        self.push_devices(window);
        self.push_profiles(window);
        self.push_plugins(window);
        self.push_groups(window);
        self.push_settings(window);
        self.push_history(window);
        self.refresh_plugin_state();
    }

    fn push_pipeline(&self, window: &MainWindow) {
        let model = self.model.borrow();
        let host = window.global::<Host>();
        host.set_enabled(model.state.pipeline(model.tab).enabled);
        host.set_device_status(model.current().device_status.as_str().into());
        window
            .global::<Live>()
            .set_streaming(model.current().streaming);
    }

    fn push_history(&self, window: &MainWindow) {
        let model = self.model.borrow();
        let history = &model.current().history;
        let host = window.global::<Host>();
        host.set_can_undo(history.can_undo());
        host.set_can_redo(history.can_redo());
    }

    fn push_devices(&self, window: &MainWindow) {
        let model = self.model.borrow();
        let current = model.current();
        let mut entries: Vec<SharedString> = FOLLOW_ENTRIES
            .iter()
            .map(|(label, _)| SharedString::from(*label))
            .collect();
        entries.extend(
            current
                .devices
                .iter()
                .map(|d| SharedString::from(d.description.as_str())),
        );
        let index = match model.state.pipeline(model.tab).selection() {
            DeviceSelection::Follow(follow) => FOLLOW_ENTRIES
                .iter()
                .position(|(_, f)| *f == follow)
                .unwrap_or_default(),
            DeviceSelection::Device(chosen) => {
                match current.devices.iter().position(|d| d.name == chosen.name) {
                    Some(i) => FOLLOW_ENTRIES.len() + i,
                    None => {
                        let label = chosen.description.as_deref().unwrap_or(&chosen.name);
                        entries.push(format!("{label} (not connected)").into());
                        entries.len() - 1
                    }
                }
            }
        };
        let host = window.global::<Host>();
        host.set_devices(string_model(entries));
        host.set_device_index(index as i32);
    }

    fn push_profiles(&self, window: &MainWindow) {
        let model = self.model.borrow();
        let current = model.current();
        let index = current
            .profiles
            .iter()
            .position(|p| *p == current.profile_name);
        let host = window.global::<Host>();
        host.set_profiles(string_model(
            current.profiles.iter().map(|p| p.as_str().into()).collect(),
        ));
        host.set_profile_index(index.map_or(-1, |i| i as i32));
    }

    /// Shows pipeline `kind`'s profiles in the window (if it is the current
    /// tab) and in the tray.
    fn push_profiles_of(&self, kind: PipelineKind) {
        self.with_tab(kind, |window| self.push_profiles(window));
        self.push_tray_profiles(kind);
    }

    fn push_plugins(&self, window: &MainWindow) {
        let rows = self.rows();
        let model = self.model.borrow();
        let current = model.current();
        let items: Vec<PluginItem> = rows
            .iter()
            .filter_map(|&index| Some((self.plugin(index)?, self.views.get(index)?)))
            .map(|(plugin, view)| PluginItem {
                id: plugin.info().id.into(),
                name: plugin.info().name.into(),
                bypassed: current.profile.is_bypassed(plugin),
                has_view: view.is_some(),
            })
            .collect();
        let selected = rows
            .iter()
            .position(|&i| current.selected_plugin == Some(i));
        let host = window.global::<Host>();
        host.set_plugins(ModelRc::new(VecModel::from(items)));
        host.set_hide_bypassed(model.state.hide_bypassed);
        host.set_selected_plugin(selected.map_or(-1, |row| row as i32));
    }

    fn push_groups(&self, window: &MainWindow) {
        let model = self.model.borrow();
        let current = model.current();
        let host = window.global::<Host>();
        let grouping = GROUPINGS
            .iter()
            .position(|&g| g == current.profile.grouping())
            .unwrap_or(0);
        host.set_grouping_index(grouping as i32);
        host.set_layout_known(!current.layout.is_empty());
        host.set_groups(string_model(
            current
                .groups
                .keys
                .iter()
                .map(|k| group_label(k).into())
                .collect(),
        ));
        host.set_group_index(current.group as i32);
    }

    /// Re-evaluates every curve of the current tab's edited group at its
    /// pipeline's rate, redraws, and shows the selected plugin's settings.
    fn refresh_plugin_state(&self) {
        {
            let model = self.model.borrow();
            let current = model.current();
            let mut curves = self.curves.borrow_mut();
            if curves.rate() != current.rate {
                curves.set_rate(&self.registry, current.rate);
            }
            self.update_curves(&mut curves, current);
        }
        self.render_curves();
        let selected = self.model.borrow().current().selected_plugin;
        if let Some(selected) = selected {
            self.show_plugin(selected);
        }
    }

    fn show_plugin(&self, index: usize) {
        let (Some(plugin), Some(Some(view))) = (self.plugin(index), self.views.get(index)) else {
            return;
        };
        let settings = self.model.borrow().current().shown(plugin);
        self.with_window(|window| view.show(window, settings.as_ref()));
    }

    fn render_curves(&self) {
        let (selected, bypassed) = {
            let model = self.model.borrow();
            let current = model.current();
            // Plugins the pipeline does not run take no part in the curve.
            let bypassed: Vec<bool> = self
                .registry
                .iter()
                .enumerate()
                .map(|(i, p)| {
                    current.profile.is_bypassed(p) || !self.registry.runs_in(model.tab, i)
                })
                .collect();
            (current.selected_plugin, bypassed)
        };
        let image = self.curves.borrow_mut().render(selected, &bypassed);
        if let Some(image) = image {
            self.with_window(|window| window.global::<Curves>().set_image(image));
        }
    }

    fn resize_curves(&self, width: f32, height: f32) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let scale = window.window().scale_factor();
        let (width, height) = (
            width.round().max(0.0) as u32,
            height.round().max(0.0) as u32,
        );
        let mut curves = self.curves.borrow_mut();
        if curves.set_size(width, height, scale) {
            self.update_curves(&mut curves, self.model.borrow().current());
            drop(curves);
            self.render_curves();
        }
    }

    /// Re-evaluates every plugin's curve for `pipeline`'s edited group.
    fn update_curves(&self, curves: &mut CurveSet, pipeline: &PipelineModel) {
        for (index, plugin) in self.registry.iter().enumerate() {
            curves.update(index, pipeline.shown(plugin).as_ref());
        }
    }

    pub fn show_message(&self, message: &str) {
        self.with_window(|window| window.global::<Host>().set_message(message.into()));
    }

    // ---- engine ---------------------------------------------------------

    /// Records an engine event in its pipeline's model. The window is
    /// updated only for the pipeline it shows.
    fn on_event(&self, event: Event) {
        match event {
            Event::Device {
                kind,
                description,
                layout,
                ..
            } => {
                let regrouped = {
                    let mut model = self.model.borrow_mut();
                    let pipeline = model.pipeline_mut(kind);
                    pipeline.device_status = device_status(kind, &description, &layout);
                    let changed = pipeline.layout != layout;
                    pipeline.layout = layout;
                    if changed {
                        pipeline.regroup();
                    }
                    changed
                };
                self.with_tab(kind, |window| {
                    self.push_pipeline(window);
                    if regrouped {
                        self.push_groups(window);
                        self.refresh_plugin_state();
                    }
                });
            }
            Event::Streaming { kind, streaming } => {
                self.model.borrow_mut().pipeline_mut(kind).streaming = streaming;
                self.with_tab(kind, |window| self.push_pipeline(window));
            }
            Event::Devices { kind, devices } => {
                self.model.borrow_mut().pipeline_mut(kind).devices = devices;
                self.with_tab(kind, |window| self.push_devices(window));
            }
            Event::Chosen {
                kind,
                previous,
                device,
            } => {
                {
                    let mut model = self.model.borrow_mut();
                    let state = model.state.pipeline_mut(kind);
                    // A selection changed in the meantime wins.
                    if state.device.as_ref() != Some(&previous) {
                        return;
                    }
                    state.set_selection(DeviceSelection::Device(device));
                }
                self.save_state();
                self.with_tab(kind, |window| self.push_devices(window));
            }
            Event::SampleRate { kind, rate } => {
                let rate = f64::from(rate);
                let changed = {
                    let mut model = self.model.borrow_mut();
                    let pipeline = model.pipeline_mut(kind);
                    std::mem::replace(&mut pipeline.rate, rate) != rate
                };
                if changed {
                    self.with_tab(kind, |_| self.refresh_plugin_state());
                }
            }
            // During a normal quit the event loop has ended before this
            // arrives, so it means the PipeWire thread ended on its own or
            // never connected.
            Event::Stopped => {
                self.show_message("Not connected to PipeWire; audio is not processed.");
            }
        }
    }

    /// Shows what stem removal does, and makes a calibrated hop a setting. It
    /// runs in the output pipeline, whichever the window shows.
    fn on_stems(&self, notice: Notice) {
        if let Notice::Calibrated { hop_s } = notice
            && let Some(index) = self.registry.index_of(StemsPlugin::INFO.id)
        {
            let edit = &mut |settings: &mut dyn PluginSettings| {
                if let Some(s) = settings.as_any_mut().downcast_mut::<StemSettings>() {
                    s.hop_s = hop_s;
                }
            };
            self.edit_plugin_in_every_group(PipelineKind::Output, index, edit);
        }
        self.with_window(|window| self.stems.on_notice(window, &notice));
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

    fn select_profile(&self, kind: PipelineKind, index: i32) {
        let name = {
            let model = self.model.borrow();
            let pipeline = model.pipeline(kind);
            match usize::try_from(index)
                .ok()
                .and_then(|i| pipeline.profiles.get(i))
            {
                Some(name) if *name != pipeline.profile_name => name.clone(),
                _ => return,
            }
        };
        self.switch_profile(kind, name);
    }

    /// Loads and activates a profile. The load goes through the saver, so
    /// changes to that profile still waiting to be written are on disk
    /// first.
    fn switch_profile(&self, kind: PipelineKind, name: String) {
        let registry = self.registry.clone();
        let loaded = {
            let name = name.clone();
            self.saver
                .with_store(move |store| store.load(kind, &name, &registry))
        };
        match loaded {
            Ok(profile) => self.activate(kind, name, profile),
            Err(e) => {
                self.show_message(&format!("Cannot load the profile \"{name}\": {e}"));
                self.push_profiles_of(kind);
            }
        }
    }

    fn activate(&self, kind: PipelineKind, name: String, profile: Profile) {
        {
            let mut model = self.model.borrow_mut();
            model.state.pipeline_mut(kind).active_profile = name.clone();
            let pipeline = model.pipeline_mut(kind);
            pipeline.profile_name = name;
            pipeline.profile = profile;
            pipeline.history.clear();
            pipeline.regroup();
            pipeline.select_first_enabled();
        }
        let profile = self.model.borrow().pipeline(kind).profile.clone();
        self.with_engine(|engine| engine.set_profile(kind, profile));
        self.save_state();
        self.push_profiles_of(kind);
        self.with_tab(kind, |window| {
            self.push_plugins(window);
            self.push_groups(window);
            self.push_history(window);
            self.refresh_plugin_state();
        });
    }

    /// Runs a file operation for the current tab's pipeline on the saver
    /// thread after pending writes, then re-reads its profile list. Returns
    /// whether it succeeded.
    fn store_operation(
        &self,
        what: &str,
        op: impl FnOnce(
            &oxitone_core::ProfileStore,
            PipelineKind,
        ) -> Result<(), oxitone_core::StoreError>
        + Send
        + 'static,
    ) -> bool {
        let kind = self.tab();
        let (result, profiles) = self.saver.with_store(move |store| {
            let result = op(store, kind);
            (result, store.list(kind))
        });
        match profiles {
            Ok(profiles) => self.model.borrow_mut().pipeline_mut(kind).profiles = profiles,
            Err(e) => log::error!("cannot list profiles: {e}"),
        }
        match result {
            Ok(()) => true,
            Err(e) => {
                self.show_message(&format!("Cannot {what}: {e}"));
                self.push_profiles_of(kind);
                false
            }
        }
    }

    fn create_profile(&self, name: &str) {
        let (name, profile) = (name.trim().to_owned(), Profile::flat());
        let created = {
            let (name, profile) = (name.clone(), profile.clone());
            self.store_operation("create the profile", move |store, kind| {
                store.create(kind, &name, &profile)
            })
        };
        if created {
            self.activate(self.tab(), name, profile);
        }
    }

    fn rename_profile(&self, name: &str) {
        let (from, to) = (
            self.model.borrow().current().profile_name.clone(),
            name.trim().to_owned(),
        );
        if from == to {
            return;
        }
        let renamed = {
            let (from, to) = (from.clone(), to.clone());
            self.store_operation("rename the profile", move |store, kind| {
                store.rename(kind, &from, &to)
            })
        };
        if renamed {
            let kind = {
                let mut model = self.model.borrow_mut();
                let kind = model.tab;
                model.state.pipeline_mut(kind).active_profile = to.clone();
                model.current_mut().profile_name = to;
                kind
            };
            self.save_state();
            self.push_profiles_of(kind);
        }
    }

    fn duplicate_profile(&self, name: &str) {
        let (from, to) = (
            self.model.borrow().current().profile_name.clone(),
            name.trim().to_owned(),
        );
        let duplicated = {
            let to = to.clone();
            self.store_operation("duplicate the profile", move |store, kind| {
                store.duplicate(kind, &from, &to)
            })
        };
        if duplicated {
            // The copy is identical to the profile in memory.
            let profile = self.model.borrow().current().profile.clone();
            self.activate(self.tab(), to, profile);
        }
    }

    fn delete_profile(&self) {
        let (name, index) = {
            let model = self.model.borrow();
            let current = model.current();
            if current.profiles.len() < 2 {
                return;
            }
            let index = current
                .profiles
                .iter()
                .position(|p| *p == current.profile_name);
            (current.profile_name.clone(), index.unwrap_or(0))
        };
        let deleted = {
            let name = name.clone();
            self.store_operation("delete the profile", move |store, kind| {
                store.delete(kind, &name)
            })
        };
        if deleted {
            let kind = self.tab();
            let next = {
                let model = self.model.borrow();
                let profiles = &model.current().profiles;
                profiles
                    .get(index.min(profiles.len().saturating_sub(1)))
                    .cloned()
            };
            match next {
                Some(next) => self.switch_profile(kind, next),
                None => self.activate(kind, "Flat".to_owned(), Profile::flat()),
            }
        }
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

    // ---- plugin edits ---------------------------------------------------

    /// The pipeline and group the window edits now.
    fn target(&self) -> Target {
        self.model.borrow().target()
    }

    /// Settings of plugin `index` for `target` (the shown group if `None`),
    /// or `None` if the target's group no longer exists.
    fn plugin_settings(
        &self,
        index: usize,
        target: Option<&Target>,
    ) -> Option<Box<dyn PluginSettings>> {
        let plugin = self.plugin(index)?;
        let model = self.model.borrow();
        let (pipeline, group) = resolve(&model, target)?;
        Some(pipeline.effective(plugin, group))
    }

    /// Applies an edit to plugin `index` in `target` (the shown group if
    /// `None`): updates the profile, the running chain and the saved file,
    /// and the curve and view if the window shows that group.
    /// `control` names the control that a continuous adjustment (drag,
    /// scroll, pinch) changes, so that it is undone as one step.
    fn edit_plugin(
        &self,
        index: usize,
        target: Option<&Target>,
        control: Option<Control>,
        f: &mut dyn FnMut(&mut dyn PluginSettings),
    ) {
        let Some(plugin) = self.plugin(index) else {
            return;
        };
        let (kind, settings, shown) = {
            let mut model = self.model.borrow_mut();
            let current = model.target();
            let target = target.unwrap_or(&current).clone();
            let Some((pipeline, group)) = resolve(&model, Some(&target)) else {
                log::warn!("dropped an edit for a group that no longer exists");
                return;
            };
            let previous = pipeline.effective(plugin, group);
            let mut edited = previous.clone();
            f(edited.as_mut());
            if edited == previous {
                return;
            }
            let key = control.map(|control| EditKey {
                plugin: index,
                target: target.clone(),
                control,
            });
            let pipeline = model.pipeline_mut(target.kind);
            let before =
                (!pipeline.history.extends(key.as_ref())).then(|| pipeline.profile.clone());
            let result = pipeline.profile.set_group_settings(
                &self.registry,
                plugin.info().id,
                &target.group,
                edited.clone(),
            );
            if let Err(e) = result {
                log::error!("cannot edit {}: {e}", plugin.info().id);
                return;
            }
            if let Some(before) = before {
                pipeline.history.push(before, key);
            }
            (target.kind, edited, target == current)
        };
        self.commit_profile(kind);
        if shown {
            self.curves.borrow_mut().update(index, settings.as_ref());
            self.render_curves();
            if let Some(Some(view)) = self.views.get(index) {
                self.with_window(|window| view.edited(window, settings.as_ref()));
            }
        }
    }

    /// Applies an edit to plugin `index` in every channel group of pipeline
    /// `kind`, as one undo step: for a setting the whole plugin shares.
    fn edit_plugin_in_every_group(
        &self,
        kind: PipelineKind,
        index: usize,
        f: &mut dyn FnMut(&mut dyn PluginSettings),
    ) {
        let Some(plugin) = self.plugin(index) else {
            return;
        };
        let settings = {
            let mut model = self.model.borrow_mut();
            let pipeline = model.pipeline_mut(kind);
            // All read before any is written: groups can fall back to one
            // another.
            let mut edits = Vec::new();
            for (group, key) in pipeline.groups.keys.iter().enumerate() {
                let mut settings = pipeline.effective(plugin, group);
                let previous = settings.clone();
                f(settings.as_mut());
                if settings != previous {
                    edits.push((key.clone(), settings));
                }
            }
            if edits.is_empty() {
                return;
            }
            pipeline.history.push(pipeline.profile.clone(), None);
            for (key, settings) in edits {
                let result = pipeline.profile.set_group_settings(
                    &self.registry,
                    plugin.info().id,
                    &key,
                    settings,
                );
                if let Err(e) = result {
                    log::error!("cannot edit {}: {e}", plugin.info().id);
                }
            }
            pipeline.shown(plugin)
        };
        self.commit_profile(kind);
        if let Some(Some(view)) = self.views.get(index) {
            self.with_tab(kind, |window| view.edited(window, settings.as_ref()));
        }
    }
}

/// Catalogue index of the first enabled plugin in `profile`'s processing
/// order, which is selected until the user picks another.
fn first_enabled_plugin(
    registry: &Registry,
    profile: &Profile,
    kind: PipelineKind,
) -> Option<usize> {
    profile
        .chain_order(registry, kind)
        .into_iter()
        .find(|&index| {
            registry
                .iter()
                .nth(index)
                .is_some_and(|plugin| !profile.is_bypassed(plugin))
        })
}

/// The pipeline and group index a target names; the shown group if `None`.
fn resolve<'m>(model: &'m Model, target: Option<&Target>) -> Option<(&'m PipelineModel, usize)> {
    match target {
        None => Some((model.current(), model.current().group)),
        Some(target) => {
            let pipeline = model.pipeline(target.kind);
            let group = pipeline
                .groups
                .keys
                .iter()
                .position(|k| *k == target.group)?;
            Some((pipeline, group))
        }
    }
}

fn string_model(items: Vec<SharedString>) -> ModelRc<SharedString> {
    ModelRc::new(VecModel::from(items))
}

fn group_label(key: &str) -> &str {
    match key {
        ALL => "All channels",
        "front" => "Front",
        "center" => "Center",
        "lfe" => "LFE",
        "surround" => "Surround",
        "rear" => "Rear",
        "other" => "Other",
        position => position,
    }
}

fn device_status(kind: PipelineKind, description: &str, layout: &ChannelLayout) -> String {
    let channels = layout.channels();
    let unit = if channels == 1 { "channel" } else { "channels" };
    let verb = match kind {
        PipelineKind::Output => "Playing to",
        PipelineKind::Input => "Recording from",
    };
    format!(
        "{verb} {description} · {channels} {unit} ({})",
        layout.to_property()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_enabled_plugin_in_chain_order_is_selected() {
        let registry = Registry::builtin();
        let kind = PipelineKind::Output;
        let order = registry.default_order(kind).to_vec();
        let id = |index| registry.iter().nth(index).unwrap().info().id;
        let mut profile = Profile::flat();
        for &index in &order {
            profile.set_bypassed(&registry, id(index), true).unwrap();
        }
        assert_eq!(first_enabled_plugin(&registry, &profile, kind), None);

        profile
            .set_bypassed(&registry, id(order[1]), false)
            .unwrap();
        profile
            .set_bypassed(&registry, id(order[2]), false)
            .unwrap();
        assert_eq!(
            first_enabled_plugin(&registry, &profile, kind),
            Some(order[1])
        );

        profile.move_plugin(&registry, kind, 2, 0);
        assert_eq!(
            first_enabled_plugin(&registry, &profile, kind),
            Some(order[2])
        );
    }
}
