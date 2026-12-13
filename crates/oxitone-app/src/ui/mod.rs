//! The Slint UI. It owns the main thread and the model the user edits: the
//! active profile and the application state. Edits go to the PipeWire
//! thread through [`EngineHandle`] and to disk through the debounced
//! [`Saver`]; engine events come back through
//! `slint::invoke_from_event_loop`. Nothing polls: the window renders only
//! when a property it shows changes.

mod curves;
mod plugins;
mod shell;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use oxitone_core::groups::ALL;
use oxitone_core::{
    AppState, ChannelGroups, ChannelLayout, Grouping, PipelineKind, Plugin, PluginSettings,
    Profile, Registry, Saver,
};
use oxitone_pw::{Device, EngineHandle, Event};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::autostart::Autostart;
use curves::CurveSet;
use plugins::{Editor, PluginUi};

slint::include_modules!();

/// The pipeline the UI edits; the input pipeline arrives with M6.
const KIND: PipelineKind = PipelineKind::Output;
/// Assumed until the engine reports the graph's rate.
const DEFAULT_RATE: f64 = 48_000.0;
const GROUPINGS: [Grouping; 3] = [Grouping::Linked, Grouping::Roles, Grouping::Individual];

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
    pub engine: EngineHandle,
    /// Start with the window hidden.
    pub start_hidden: bool,
    /// Whether a tray host is on the bus at start.
    pub tray_host: bool,
    pub autostart: Autostart,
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
    } else if !tray_host {
        // Hidden with no tray, the window could only come back by
        // launching OxiTone again.
        log::warn!("no system tray: showing the window despite --hidden");
        app.show_window();
    }
    let result = slint::run_event_loop_until_quit();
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

struct Model {
    state: AppState,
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
    selected_plugin: usize,
    tray_host: bool,
}

impl Model {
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

    fn group_key(&self) -> &str {
        &self.groups.keys[self.group]
    }

    /// Settings of `plugin` for the edited group, through the group
    /// fallbacks, or the plugin's defaults.
    fn effective(&self, plugin: &dyn Plugin) -> Box<dyn PluginSettings> {
        let resolved = if self.layout.is_empty() {
            self.profile.group_settings(plugin.info().id, ALL)
        } else {
            self.profile
                .resolve_groups(plugin, &self.groups, &self.layout)
                .get(self.group)
                .copied()
                .flatten()
        };
        resolved.map_or_else(|| plugin.default_settings(), |s| s.clone_box())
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
    curves: RefCell<CurveSet>,
    tray: Tray,
    autostart: Autostart,
}

impl App {
    fn new(window: &MainWindow, tray: Tray, context: Context) -> Rc<App> {
        let mut views: Vec<Option<Box<dyn PluginUi>>> =
            context.registry.iter().map(|_| None).collect();
        for view in plugins::all() {
            match context
                .registry
                .iter()
                .position(|p| p.info().id == view.id())
            {
                Some(index) => views[index] = Some(view),
                None => log::warn!("view for unknown plugin {}", view.id()),
            }
        }
        let mut model = Model {
            state: context.state,
            profiles: context.output.profiles,
            profile_name: context.output.profile_name,
            profile: context.output.profile,
            layout: ChannelLayout::default(),
            groups: ChannelGroups {
                keys: Vec::new(),
                channel_group: Vec::new(),
            },
            group: 0,
            devices: Vec::new(),
            device_status: String::new(),
            selected_plugin: 0,
            tray_host: context.tray_host,
        };
        model.regroup();
        let app = Rc::new(App {
            window: window.as_weak(),
            curves: RefCell::new(CurveSet::new(&context.registry, DEFAULT_RATE)),
            registry: context.registry,
            saver: context.saver,
            engine: RefCell::new(Some(context.engine)),
            model: RefCell::new(model),
            views,
            tray,
            autostart: context.autostart,
        });
        app.bind(window);
        app.bind_shell(window);
        app.count_frames(window);
        app.tray.set_host_available(app.model.borrow().tray_host);
        app.push_all(window);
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

    fn bind(self: &Rc<Self>, window: &MainWindow) {
        let host = window.global::<Host>();
        host.on_set_enabled(self.handler1(App::set_enabled));
        host.on_select_device(self.handler1(App::select_device));
        host.on_select_profile(self.handler1(App::select_profile));
        host.on_create_profile(self.handler1(|app, name: SharedString| app.create_profile(&name)));
        host.on_rename_profile(self.handler1(|app, name: SharedString| app.rename_profile(&name)));
        host.on_duplicate_profile(
            self.handler1(|app, name: SharedString| app.duplicate_profile(&name)),
        );
        host.on_delete_profile(self.handler0(App::delete_profile));
        host.on_select_plugin(self.handler1(App::select_plugin));
        let weak = Rc::downgrade(self);
        host.on_set_bypassed(move |index, bypassed| {
            if let Some(app) = weak.upgrade() {
                app.set_bypassed(index, bypassed);
            }
        });
        host.on_set_grouping(self.handler1(App::set_grouping));
        host.on_select_group(self.handler1(App::select_group));
        host.on_dismiss_message(self.handler0(|app| app.show_message("")));

        let curves = window.global::<Curves>();
        curves.set_min_freq(curves::MIN_FREQ as f32);
        curves.set_max_freq(curves::MAX_FREQ as f32);
        curves.set_db_range(curves::DB_RANGE as f32);
        let weak = Rc::downgrade(self);
        curves.on_resized(move |width, height| {
            if let Some(app) = weak.upgrade() {
                app.resize_curves(width, height);
            }
        });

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

    fn plugin(&self, index: usize) -> Option<&dyn Plugin> {
        self.registry.iter().nth(index)
    }

    // ---- pushing state to the view --------------------------------------

    fn push_all(&self, window: &MainWindow) {
        self.push_pipeline(window);
        self.push_devices(window);
        self.push_profiles(window);
        self.push_plugins(window);
        self.push_groups(window);
        self.push_settings(window);
        self.refresh_plugin_state();
    }

    fn push_pipeline(&self, window: &MainWindow) {
        let model = self.model.borrow();
        let host = window.global::<Host>();
        host.set_enabled(model.state.pipeline(KIND).enabled);
        host.set_device_status(model.device_status.as_str().into());
        drop(model);
        self.push_tray_pipeline();
    }

    fn push_devices(&self, window: &MainWindow) {
        let model = self.model.borrow();
        let pinned = model.state.pipeline(KIND).device.as_deref();
        let mut entries: Vec<SharedString> = vec!["Follow system default".into()];
        entries.extend(
            model
                .devices
                .iter()
                .map(|d| SharedString::from(d.description.as_str())),
        );
        let index = match pinned {
            None => 0,
            Some(name) => match model.devices.iter().position(|d| d.name == name) {
                Some(i) => i + 1,
                None => {
                    entries.push(format!("{name} (not connected)").into());
                    entries.len() - 1
                }
            },
        };
        let host = window.global::<Host>();
        host.set_devices(string_model(entries));
        host.set_device_index(index as i32);
    }

    fn push_profiles(&self, window: &MainWindow) {
        let model = self.model.borrow();
        let index = model.profiles.iter().position(|p| *p == model.profile_name);
        let host = window.global::<Host>();
        host.set_profiles(string_model(
            model.profiles.iter().map(|p| p.as_str().into()).collect(),
        ));
        host.set_profile_index(index.map_or(-1, |i| i as i32));
        drop(model);
        self.push_tray_profiles();
    }

    fn push_plugins(&self, window: &MainWindow) {
        let model = self.model.borrow();
        let items: Vec<PluginItem> = self
            .registry
            .iter()
            .zip(&self.views)
            .map(|(plugin, view)| PluginItem {
                id: plugin.info().id.into(),
                name: plugin.info().name.into(),
                bypassed: model.profile.is_bypassed(plugin.info().id),
                has_view: view.is_some(),
            })
            .collect();
        let host = window.global::<Host>();
        host.set_plugins(ModelRc::from(Rc::new(VecModel::from(items))));
        host.set_selected_plugin(model.selected_plugin as i32);
    }

    fn push_groups(&self, window: &MainWindow) {
        let model = self.model.borrow();
        let host = window.global::<Host>();
        let grouping = GROUPINGS
            .iter()
            .position(|&g| g == model.profile.grouping())
            .unwrap_or(0);
        host.set_grouping_index(grouping as i32);
        host.set_layout_known(!model.layout.is_empty());
        host.set_groups(string_model(
            model
                .groups
                .keys
                .iter()
                .map(|k| group_label(k).into())
                .collect(),
        ));
        host.set_group_index(model.group as i32);
    }

    /// Re-evaluates every curve for the edited group, redraws, and shows the
    /// selected plugin's settings.
    fn refresh_plugin_state(&self) {
        {
            let model = self.model.borrow();
            let mut curves = self.curves.borrow_mut();
            for (index, plugin) in self.registry.iter().enumerate() {
                curves.update(index, model.effective(plugin).as_ref());
            }
        }
        self.render_curves();
        let selected = self.model.borrow().selected_plugin;
        self.show_plugin(selected);
    }

    fn show_plugin(&self, index: usize) {
        let (Some(plugin), Some(Some(view))) = (self.plugin(index), self.views.get(index)) else {
            return;
        };
        let settings = self.model.borrow().effective(plugin);
        self.with_window(|window| view.show(window, settings.as_ref()));
    }

    fn render_curves(&self) {
        let (selected, bypassed) = {
            let model = self.model.borrow();
            let bypassed: Vec<bool> = self
                .registry
                .iter()
                .map(|p| model.profile.is_bypassed(p.info().id))
                .collect();
            (model.selected_plugin, bypassed)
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
        if self.curves.borrow_mut().set_size(width, height, scale) {
            let model = self.model.borrow();
            let mut curves = self.curves.borrow_mut();
            for (index, plugin) in self.registry.iter().enumerate() {
                curves.update(index, model.effective(plugin).as_ref());
            }
            drop((model, curves));
            self.render_curves();
        }
    }

    pub fn show_message(&self, message: &str) {
        self.with_window(|window| window.global::<Host>().set_message(message.into()));
    }

    // ---- engine ---------------------------------------------------------

    fn on_event(&self, event: Event) {
        match event {
            Event::Device {
                kind: KIND,
                description,
                layout,
                ..
            } => {
                let regrouped = {
                    let mut model = self.model.borrow_mut();
                    model.device_status = device_status(&description, &layout);
                    let changed = model.layout != layout;
                    model.layout = layout;
                    if changed {
                        model.regroup();
                    }
                    changed
                };
                self.with_window(|window| {
                    self.push_pipeline(window);
                    if regrouped {
                        self.push_groups(window);
                    }
                });
                if regrouped {
                    self.refresh_plugin_state();
                }
            }
            Event::Devices {
                kind: KIND,
                devices,
            } => {
                self.model.borrow_mut().devices = devices;
                self.with_window(|window| self.push_devices(window));
            }
            Event::SampleRate { kind: KIND, rate } => {
                let rate = f64::from(rate);
                if self.curves.borrow().rate() != rate {
                    self.curves.borrow_mut().set_rate(&self.registry, rate);
                    self.refresh_plugin_state();
                }
            }
            // During a normal quit the event loop has ended before this
            // arrives, so it means the PipeWire thread ended on its own.
            Event::Stopped => {
                self.show_message("The PipeWire connection was lost; audio is not processed.");
            }
            // The input pipeline is not shown yet.
            Event::Device { .. } | Event::Devices { .. } | Event::SampleRate { .. } => {}
        }
    }

    fn with_engine(&self, f: impl FnOnce(&EngineHandle) -> Result<(), oxitone_pw::Error>) {
        if let Some(engine) = self.engine.borrow().as_ref()
            && let Err(e) = f(engine)
        {
            log::error!("{e}");
        }
    }

    /// Applies the profile to the running chain and schedules saving it.
    fn commit_profile(&self) {
        let model = self.model.borrow();
        self.with_engine(|engine| engine.set_profile(KIND, model.profile.clone()));
        self.saver
            .save_profile(KIND, model.profile_name.clone(), model.profile.clone());
    }

    fn save_state(&self) {
        self.saver.save_state(self.model.borrow().state.clone());
    }

    // ---- host actions ---------------------------------------------------

    /// Turns the pipeline on or off, from the window or the tray.
    fn set_enabled(&self, enabled: bool) {
        self.model.borrow_mut().state.pipeline_mut(KIND).enabled = enabled;
        self.with_engine(|engine| engine.set_enabled(KIND, enabled));
        self.save_state();
        self.with_window(|window| self.push_pipeline(window));
    }

    fn select_device(&self, index: i32) {
        let device = {
            let mut model = self.model.borrow_mut();
            let device = match usize::try_from(index) {
                Ok(0) | Err(_) => None,
                Ok(i) => match model.devices.get(i - 1) {
                    Some(d) => Some(d.name.clone()),
                    // The "not connected" entry keeps the pinned device.
                    None => return,
                },
            };
            model.state.pipeline_mut(KIND).device = device.clone();
            device
        };
        self.with_engine(|engine| engine.set_device(KIND, device));
        self.save_state();
        self.with_window(|window| self.push_devices(window));
    }

    fn select_profile(&self, index: i32) {
        let name = {
            let model = self.model.borrow();
            match usize::try_from(index)
                .ok()
                .and_then(|i| model.profiles.get(i))
            {
                Some(name) if *name != model.profile_name => name.clone(),
                _ => return,
            }
        };
        self.switch_profile(name);
    }

    /// Loads and activates a profile. The load goes through the saver, so
    /// changes to that profile still waiting to be written are on disk
    /// first.
    fn switch_profile(&self, name: String) {
        let registry = self.registry.clone();
        let loaded = {
            let name = name.clone();
            self.saver
                .with_store(move |store| store.load(KIND, &name, &registry))
        };
        match loaded {
            Ok(profile) => self.activate(name, profile),
            Err(e) => {
                self.show_message(&format!("Cannot load the profile \"{name}\": {e}"));
                self.with_window(|window| self.push_profiles(window));
            }
        }
    }

    fn activate(&self, name: String, profile: Profile) {
        {
            let mut model = self.model.borrow_mut();
            model.state.pipeline_mut(KIND).active_profile = name.clone();
            model.profile_name = name;
            model.profile = profile;
            model.regroup();
        }
        let profile = self.model.borrow().profile.clone();
        self.with_engine(|engine| engine.set_profile(KIND, profile));
        self.save_state();
        self.with_window(|window| {
            self.push_profiles(window);
            self.push_plugins(window);
            self.push_groups(window);
        });
        self.refresh_plugin_state();
    }

    /// Runs a file operation on the saver thread after pending writes, then
    /// re-reads the profile list. Returns whether it succeeded.
    fn store_operation(
        &self,
        what: &str,
        op: impl FnOnce(&oxitone_core::ProfileStore) -> Result<(), oxitone_core::StoreError>
        + Send
        + 'static,
    ) -> bool {
        let (result, profiles) = self.saver.with_store(move |store| {
            let result = op(store);
            (result, store.list(KIND))
        });
        match profiles {
            Ok(profiles) => self.model.borrow_mut().profiles = profiles,
            Err(e) => log::error!("cannot list profiles: {e}"),
        }
        match result {
            Ok(()) => true,
            Err(e) => {
                self.show_message(&format!("Cannot {what}: {e}"));
                self.with_window(|window| self.push_profiles(window));
                false
            }
        }
    }

    fn create_profile(&self, name: &str) {
        let (name, profile) = (name.trim().to_owned(), Profile::flat());
        let created = {
            let (name, profile) = (name.clone(), profile.clone());
            self.store_operation("create the profile", move |store| {
                store.create(KIND, &name, &profile)
            })
        };
        if created {
            self.activate(name, profile);
        }
    }

    fn rename_profile(&self, name: &str) {
        let (from, to) = (
            self.model.borrow().profile_name.clone(),
            name.trim().to_owned(),
        );
        if from == to {
            return;
        }
        let renamed = {
            let (from, to) = (from.clone(), to.clone());
            self.store_operation("rename the profile", move |store| {
                store.rename(KIND, &from, &to)
            })
        };
        if renamed {
            {
                let mut model = self.model.borrow_mut();
                model.state.pipeline_mut(KIND).active_profile = to.clone();
                model.profile_name = to;
            }
            self.save_state();
            self.with_window(|window| self.push_profiles(window));
        }
    }

    fn duplicate_profile(&self, name: &str) {
        let (from, to) = (
            self.model.borrow().profile_name.clone(),
            name.trim().to_owned(),
        );
        let duplicated = {
            let to = to.clone();
            self.store_operation("duplicate the profile", move |store| {
                store.duplicate(KIND, &from, &to)
            })
        };
        if duplicated {
            // The copy is identical to the profile in memory.
            let profile = self.model.borrow().profile.clone();
            self.activate(to, profile);
        }
    }

    fn delete_profile(&self) {
        let (name, index) = {
            let model = self.model.borrow();
            if model.profiles.len() < 2 {
                return;
            }
            let index = model.profiles.iter().position(|p| *p == model.profile_name);
            (model.profile_name.clone(), index.unwrap_or(0))
        };
        let deleted = {
            let name = name.clone();
            self.store_operation("delete the profile", move |store| store.delete(KIND, &name))
        };
        if deleted {
            let next = {
                let model = self.model.borrow();
                model
                    .profiles
                    .get(index.min(model.profiles.len().saturating_sub(1)))
                    .cloned()
            };
            match next {
                Some(next) => self.switch_profile(next),
                None => self.activate("Flat".to_owned(), Profile::flat()),
            }
        }
    }

    fn select_plugin(&self, index: i32) {
        let Ok(index) = usize::try_from(index) else {
            return;
        };
        if index >= self.views.len() {
            return;
        }
        self.model.borrow_mut().selected_plugin = index;
        self.with_window(|window| window.global::<Host>().set_selected_plugin(index as i32));
        self.render_curves();
        self.show_plugin(index);
    }

    fn set_bypassed(&self, index: i32, bypassed: bool) {
        let Some(plugin) = usize::try_from(index).ok().and_then(|i| self.plugin(i)) else {
            return;
        };
        let result = self.model.borrow_mut().profile.set_bypassed(
            &self.registry,
            plugin.info().id,
            bypassed,
        );
        if let Err(e) = result {
            log::error!("cannot bypass {}: {e}", plugin.info().id);
            return;
        }
        self.commit_profile();
        self.with_window(|window| self.push_plugins(window));
        self.render_curves();
    }

    fn set_grouping(&self, index: i32) {
        let Some(&grouping) = usize::try_from(index).ok().and_then(|i| GROUPINGS.get(i)) else {
            return;
        };
        {
            let mut model = self.model.borrow_mut();
            if model.layout.is_empty() || model.profile.grouping() == grouping {
                return;
            }
            let layout = model.layout.clone();
            model.profile.set_grouping(grouping, &layout);
            model.group = 0;
            model.regroup();
        }
        self.commit_profile();
        self.with_window(|window| self.push_groups(window));
        self.refresh_plugin_state();
    }

    fn select_group(&self, index: i32) {
        let Ok(index) = usize::try_from(index) else {
            return;
        };
        {
            let mut model = self.model.borrow_mut();
            if index >= model.groups.keys.len() {
                return;
            }
            model.group = index;
        }
        self.refresh_plugin_state();
    }

    // ---- plugin edits ---------------------------------------------------

    /// Settings of plugin `index` for the edited group.
    fn plugin_settings(&self, index: usize) -> Box<dyn PluginSettings> {
        let plugin = self.plugin(index).expect("views exist only for plugins");
        self.model.borrow().effective(plugin)
    }

    /// Applies an edit to plugin `index` in the edited group: updates the
    /// profile, the running chain, the saved file and the curve.
    fn edit_plugin(&self, index: usize, f: &mut dyn FnMut(&mut dyn PluginSettings)) {
        let Some(plugin) = self.plugin(index) else {
            return;
        };
        let settings = {
            let mut model = self.model.borrow_mut();
            let current = model.effective(plugin);
            let mut edited = current.clone();
            f(edited.as_mut());
            if edited == current {
                return;
            }
            let key = model.group_key().to_owned();
            let result = model.profile.set_group_settings(
                &self.registry,
                plugin.info().id,
                &key,
                edited.clone(),
            );
            if let Err(e) = result {
                log::error!("cannot edit {}: {e}", plugin.info().id);
                return;
            }
            edited
        };
        self.commit_profile();
        self.curves.borrow_mut().update(index, settings.as_ref());
        self.render_curves();
        if let Some(Some(view)) = self.views.get(index) {
            self.with_window(|window| view.edited(window, settings.as_ref()));
        }
    }
}

fn string_model(items: Vec<SharedString>) -> ModelRc<SharedString> {
    ModelRc::from(Rc::new(VecModel::from(items)))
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

fn device_status(description: &str, layout: &ChannelLayout) -> String {
    let channels = layout.channels();
    let unit = if channels == 1 { "channel" } else { "channels" };
    format!(
        "Playing to {description} · {channels} {unit} ({})",
        layout.to_property()
    )
}
