//! OxiTone binary: the Slint UI on the main thread, the PipeWire engine on
//! its own thread, and a thread waiting for termination signals. Closing the
//! window hides it and audio keeps being processed; quitting or SIGINT,
//! SIGTERM or SIGHUP removes OxiTone's nodes and exits.

mod signals;
mod ui;

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use oxitone_core::{AppState, Debounce, PipelineKind, Profile, ProfileStore, Registry, Saver};
use oxitone_pw::OutputConfig;
use signals::Signals;

/// The application id: the desktop entry's name and the X11/Wayland app id.
pub const APP_ID: &str = "io.github.oxitone.OxiTone";

fn main() -> ExitCode {
    // zbus (accessibility, desktop settings) logs every handshake at info.
    let filter = "info,zbus=warn,tracing=warn";
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or(filter)).init();

    // Before any thread exists, so every thread inherits the blocked mask.
    let signals = match Signals::block() {
        Ok(s) => s,
        Err(e) => {
            log::error!("cannot block signals: {e}");
            return ExitCode::FAILURE;
        }
    };
    let Some(root) = config_root() else {
        log::error!("cannot determine the configuration directory (is HOME set?)");
        return ExitCode::FAILURE;
    };
    let registry = Arc::new(Registry::builtin());
    let store = ProfileStore::new(root);
    for kind in PipelineKind::ALL {
        match store.seed_builtin(kind, &registry) {
            Ok(true) => log::info!("created the built-in {kind:?} profiles"),
            Ok(false) => {}
            Err(e) => log::error!("cannot create the built-in profiles: {e}"),
        }
    }
    let state = store.load_state().unwrap_or_else(|e| {
        log::error!("cannot read the state, using defaults: {e}");
        AppState::default()
    });
    let profiles = store.list(PipelineKind::Output).unwrap_or_else(|e| {
        log::error!("cannot list the output profiles: {e}");
        Vec::new()
    });
    let profile_name = state.output.active_profile.clone();
    let profile = load_profile(&store, &registry, &profile_name);

    let window = match ui::MainWindow::new() {
        Ok(window) => window,
        Err(e) => {
            log::error!("cannot create the window: {e}");
            return ExitCode::FAILURE;
        }
    };
    // Matches the desktop entry, so docks and task switchers find its icon.
    if let Err(e) = slint::set_xdg_app_id(APP_ID) {
        log::warn!("cannot set the application id: {e}");
    }
    let saver = Saver::spawn(store, Debounce::default(), |e| {
        log::error!("{e}");
        ui::post_error(format!("Saving failed: {e}"));
    });
    let output = OutputConfig {
        profile: profile.clone(),
        device: state.output.device.clone(),
        enabled: state.output.enabled,
    };
    let engine = oxitone_pw::spawn(registry.clone(), output, ui::post_event);

    std::thread::Builder::new()
        .name("oxitone-signals".into())
        .spawn(move || match signals.wait() {
            Ok(signal) => {
                log::info!("received signal {signal}");
                let _ = slint::invoke_from_event_loop(|| {
                    let _ = slint::quit_event_loop();
                });
            }
            Err(e) => log::error!("waiting for signals failed: {e}"),
        })
        .expect("spawning the signal thread");

    let context = ui::Context {
        registry,
        saver,
        state,
        profiles,
        profile_name,
        profile,
        engine,
    };
    let (engine, ui_result) = ui::run(window, context);
    let engine_result = engine.shutdown();
    if let Err(e) = &ui_result {
        log::error!("the UI failed: {e}");
    }
    if let Err(e) = &engine_result {
        log::error!("{e}");
    }
    if ui_result.is_ok() && engine_result.is_ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// `$XDG_CONFIG_HOME/oxitone`, defaulting to `~/.config/oxitone`.
fn config_root() -> Option<PathBuf> {
    directories::BaseDirs::new().map(|dirs| dirs.config_dir().join("oxitone"))
}

/// A profile from disk, or a flat one if it cannot be read.
fn load_profile(store: &ProfileStore, registry: &Registry, name: &str) -> Profile {
    match store.load(PipelineKind::Output, name, registry) {
        Ok(profile) => {
            log::info!("output profile: {name}");
            profile
        }
        Err(e) => {
            log::error!("cannot load output profile {name:?}, using a flat one: {e}");
            Profile::flat()
        }
    }
}
