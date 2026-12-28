//! The window's life around the editor: showing and hiding it, its
//! geometry, the tray icon and the settings. Closing hides the window; the
//! app keeps processing until it is quit from the tray, the settings or a
//! signal.

use std::rc::Rc;

use slint::ComponentHandle;
use slint::winit_030::WinitWindowAccessor;

use oxitone_core::{ColorScheme, PipelineKind, WindowState};

use super::{App, Host, MainWindow, string_model};

/// The manual of this version: the docs at its release tag. Branch builds
/// carry a placeholder version, which links the first release's manual.
const MANUAL_URL: &str = concat!(
    env!("CARGO_PKG_REPOSITORY"),
    "/blob/v",
    env!("CARGO_PKG_VERSION"),
    "/docs/manual.md"
);

/// In the order of the settings' Appearance choices.
const COLOR_SCHEMES: [ColorScheme; 3] =
    [ColorScheme::System, ColorScheme::Light, ColorScheme::Dark];

impl App {
    pub(super) fn bind_shell(self: &Rc<Self>, window: &MainWindow) {
        let weak = Rc::downgrade(self);
        window.window().on_close_requested(move || {
            if let Some(app) = weak.upgrade() {
                app.before_hide();
            }
            slint::CloseRequestResponse::HideWindow
        });

        let host = window.global::<Host>();
        host.on_set_color_scheme(self.handler1(App::set_color_scheme));
        host.on_set_autostart(self.handler1(App::set_autostart));
        host.on_set_start_hidden(self.handler1(App::set_start_hidden));
        // Another tool may have changed the entry since the last look.
        let weak = Rc::downgrade(self);
        host.on_settings_opened(move || {
            if let Some(app) = weak.upgrade() {
                app.with_window(|window| app.push_settings(window));
            }
        });
        host.on_quit(quit);
        host.set_version(env!("CARGO_PKG_VERSION").into());
        host.set_manual_url(MANUAL_URL.into());
        host.on_manual_unavailable(self.handler0(|app| {
            app.show_message(&format!(
                "Cannot open a browser. The manual is at {MANUAL_URL}"
            ));
        }));

        let tray = &self.tray;
        tray.on_toggle_window(self.handler0(App::toggle_window));
        for kind in PipelineKind::ALL {
            let set_enabled = self.handler1(move |app, enabled| app.set_enabled(kind, enabled));
            let select_profile = self.handler1(move |app, index| {
                app.select_profile(kind, index);
                // The picked item toggled its own check mark; rebuilding the
                // items restores their bindings, also when nothing changed.
                app.push_tray_profiles(kind);
            });
            match kind {
                PipelineKind::Output => {
                    tray.on_set_output_enabled(set_enabled);
                    tray.on_select_output_profile(select_profile);
                }
                PipelineKind::Input => {
                    tray.on_set_input_enabled(set_enabled);
                    tray.on_select_input_profile(select_profile);
                }
            }
        }
        tray.on_quit(quit);
    }

    // ---- window ---------------------------------------------------------

    pub(super) fn is_window_shown(&self) -> bool {
        self.window
            .upgrade()
            .is_some_and(|window| window.window().is_visible())
    }

    /// Shows the window, or raises it if it is already shown.
    pub(super) fn show_window(&self) {
        self.with_window(|window| {
            let window = window.window();
            if window.is_visible() {
                // Slint has no raise call; winit's asks the window manager.
                window.with_winit_window(|winit| {
                    winit.set_minimized(false);
                    winit.focus_window();
                });
                return;
            }
            if let Err(e) = window.show() {
                log::error!("cannot show the window: {e}");
            }
            self.watch_scopes(window.is_visible());
        });
        self.tray.set_window_shown(self.is_window_shown());
    }

    /// Hides the window completely (no taskbar entry); audio keeps running.
    fn hide_window(&self) {
        if !self.is_window_shown() {
            return;
        }
        self.before_hide();
        self.with_window(|window| {
            if let Err(e) = window.hide() {
                log::error!("cannot hide the window: {e}");
            }
        });
    }

    /// Hides the window, or shows it if it is hidden or minimised.
    fn toggle_window(&self) {
        let minimised = self
            .window
            .upgrade()
            .is_some_and(|window| window.window().is_minimized());
        if self.is_window_shown() && !minimised {
            self.hide_window();
        } else {
            self.show_window();
        }
    }

    /// Saves the geometry while the window still has it.
    fn before_hide(&self) {
        self.with_window(|window| self.save_geometry(window));
        self.watch_scopes(false);
        self.tray.set_window_shown(false);
    }

    // ---- geometry -------------------------------------------------------

    pub(super) fn restore_geometry(&self, window: &MainWindow) {
        let Some(geometry) = self.model.borrow().state.window else {
            return;
        };
        window
            .window()
            .set_size(slint::LogicalSize::new(geometry.width, geometry.height));
        window.window().set_maximized(geometry.maximized);
    }

    pub(super) fn save_geometry(&self, window: &MainWindow) {
        let maximized = window.window().is_maximized();
        let size = window
            .window()
            .size()
            .to_logical(window.window().scale_factor());
        {
            let mut model = self.model.borrow_mut();
            let previous = model.state.window;
            // A maximized window's size is the screen's; keep the size it
            // returns to.
            let (width, height) = match (maximized, previous) {
                (true, Some(p)) => (p.width, p.height),
                _ => (size.width, size.height),
            };
            let geometry = WindowState {
                width,
                height,
                maximized,
            };
            if previous == Some(geometry) {
                return;
            }
            model.state.window = Some(geometry);
        }
        self.save_state();
    }

    // ---- tray -----------------------------------------------------------

    /// Whether a tray host is on the bus. The icon registers only then.
    pub(super) fn set_tray_host(&self, available: bool) {
        let state = if available { "available" } else { "gone" };
        log::info!("system tray {state}");
        self.model.borrow_mut().tray_host = available;
        self.tray.set_host_available(available);
        self.with_window(|window| window.global::<Host>().set_tray_available(available));
        if available {
            self.note_tray_seen();
        }
    }

    /// Remembers that this desktop has a tray, so the next hidden start
    /// waits for it instead of showing the window.
    pub(super) fn note_tray_seen(&self) {
        let mut model = self.model.borrow_mut();
        model.tray_seen_this_run = true;
        if !model.state.tray_seen {
            model.state.tray_seen = true;
            drop(model);
            self.save_state();
        }
    }

    /// At exit: a run that never had a tray makes the next hidden start
    /// show the window again. Not cleared when the tray goes away, because
    /// the panel often exits before OxiTone at logout.
    pub(super) fn end_tray_record(&self) {
        let mut model = self.model.borrow_mut();
        if model.state.tray_seen && !model.tray_seen_this_run {
            model.state.tray_seen = false;
            drop(model);
            self.save_state();
        }
    }

    pub(super) fn push_tray_profiles(&self, kind: PipelineKind) {
        let model = self.model.borrow();
        let pipeline = model.pipeline(kind);
        let index = pipeline
            .profiles
            .iter()
            .position(|p| *p == pipeline.profile_name)
            .map_or(-1, |i| i as i32);
        let profiles = string_model(
            pipeline
                .profiles
                .iter()
                .map(|p| p.as_str().into())
                .collect(),
        );
        match kind {
            PipelineKind::Output => {
                self.tray.set_output_profiles(profiles);
                self.tray.set_output_profile(index);
            }
            PipelineKind::Input => {
                self.tray.set_input_profiles(profiles);
                self.tray.set_input_profile(index);
            }
        }
    }

    pub(super) fn push_tray_pipeline(&self, kind: PipelineKind) {
        let enabled = self.model.borrow().state.pipeline(kind).enabled;
        match kind {
            PipelineKind::Output => self.tray.set_output_enabled(enabled),
            PipelineKind::Input => self.tray.set_input_enabled(enabled),
        }
    }

    // ---- settings -------------------------------------------------------

    /// Shows the autostart entry's real state, whatever wrote or removed it.
    pub(super) fn push_settings(&self, window: &MainWindow) {
        let host = window.global::<Host>();
        let scheme = self.model.borrow().state.color_scheme;
        let index = COLOR_SCHEMES.iter().position(|&s| s == scheme);
        host.set_color_scheme_index(index.unwrap_or(0) as i32);
        host.set_autostart(self.autostart.is_enabled());
        host.set_start_hidden(self.model.borrow().state.start_hidden);
        host.set_tray_available(self.model.borrow().tray_host);
    }

    fn set_color_scheme(&self, index: i32) {
        let Some(&scheme) = usize::try_from(index)
            .ok()
            .and_then(|i| COLOR_SCHEMES.get(i))
        else {
            return;
        };
        self.model.borrow_mut().state.color_scheme = scheme;
        self.save_state();
    }

    fn set_start_hidden(&self, hidden: bool) {
        self.model.borrow_mut().state.start_hidden = hidden;
        self.save_state();
    }

    fn set_autostart(&self, enabled: bool) {
        let path = self.autostart.path().display();
        match self.autostart.set_enabled(enabled) {
            Ok(()) => log::info!("autostart {}: {path}", if enabled { "on" } else { "off" }),
            Err(e) => self.show_message(&format!("Cannot change {path}: {e}")),
        }
        self.with_window(|window| self.push_settings(window));
    }
}

/// Ends the event loop; `main` then removes OxiTone's nodes and exits.
fn quit() {
    if let Err(e) = slint::quit_event_loop() {
        log::error!("cannot quit the event loop: {e}");
    }
}
