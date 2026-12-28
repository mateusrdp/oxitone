//! OxiTone binary: the Slint UI on the main thread, the PipeWire engine on
//! its own thread, and a thread waiting for termination signals. Closing the
//! window hides it and audio keeps being processed; quitting or SIGINT,
//! SIGTERM or SIGHUP removes OxiTone's nodes and exits. Only one instance
//! runs per session: a later launch shows the running one's window.

mod autostart;
mod bus;
mod model;
mod signals;
mod ui;

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use autostart::Autostart;
use bus::Instance;
use oxitone_core::{
    AppState, ChannelLayout, Debounce, Meters, PipelineKind, Profile, ProfileStore, Registry,
    Saver, Scope,
};
use oxitone_pw::{EngineConfig, PipelineConfig};
use oxitone_recorder::{Recorder, RecorderPlugin};
use oxitone_stems::{Engines, StemHost, StemsPlugin};
use signals::Signals;

/// The application id: the desktop entry's name and the X11/Wayland app id.
pub const APP_ID: &str = "io.github.oxitone.OxiTone";

const USAGE: &str = "\
Usage: oxitone [--hidden]

  --hidden     start with the window hidden (only the tray icon shows)
  --help       show this help
  --version    show the version";

/// Command-line options.
#[derive(Debug, Default, PartialEq)]
struct Options {
    hidden: bool,
}

enum Command {
    Run(Options),
    Help,
    Version,
}

fn parse_args(args: impl IntoIterator<Item = OsString>) -> Result<Command, String> {
    let mut options = Options::default();
    for arg in args {
        match arg.to_str() {
            Some("--hidden") => options.hidden = true,
            Some("--help" | "-h") => return Ok(Command::Help),
            Some("--version" | "-V") => return Ok(Command::Version),
            _ => return Err(format!("unknown argument {}", arg.to_string_lossy())),
        }
    }
    Ok(Command::Run(options))
}

fn main() -> ExitCode {
    let folders = directories::BaseDirs::new();
    let cache = folders
        .as_ref()
        .map(|dirs| dirs.cache_dir().join("oxitone/stems"));
    if let Some(cache) = &cache {
        // SAFETY: the first thing the program does, so no other thread runs.
        unsafe { oxitone_stems::prepare_environment(cache) };
    }
    end_on_panic();

    // zbus (accessibility, desktop settings) logs every handshake at info.
    let filter = "info,zbus=warn,tracing=warn";
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or(filter)).init();

    let options = match parse_args(std::env::args_os().skip(1)) {
        Ok(Command::Run(options)) => options,
        Ok(Command::Help) => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Ok(Command::Version) => {
            println!("oxitone {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        Err(e) => {
            eprintln!("oxitone: {e}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };

    // Before any thread exists, so every thread inherits the blocked mask.
    let signals = match Signals::block() {
        Ok(s) => s,
        Err(e) => {
            log::error!("cannot block signals: {e}");
            return ExitCode::FAILURE;
        }
    };
    // After the signals are blocked: zbus starts threads.
    let session = match bus::claim(ui::activate) {
        Ok(Instance::First(session)) => Some(session),
        Ok(Instance::Running(connection)) => return show_running(&connection, &options),
        Err(e) => {
            log::warn!("cannot use the session bus, so a second instance is not detected: {e}");
            None
        }
    };
    // `$XDG_CONFIG_HOME`, defaulting to `~/.config`.
    let (Some(folders), Some(cache)) = (folders, cache) else {
        log::error!("cannot determine the configuration directory (is HOME set?)");
        return ExitCode::FAILURE;
    };
    let config_dir = folders.config_dir().to_owned();
    let root = config_dir.join("oxitone");
    let mut registry = Registry::builtin();
    let models = model::paths(folders.data_dir());
    let engines = Engines {
        weights: models.clone(),
        cache,
        onnx_runtime: bundled("libonnxruntime.so"),
        software: false,
    };
    let stems = StemHost::new(engines, ui::post_stems);
    registry.register(StemsPlugin::new(stems.clone()));
    // The models were trained on unprocessed music.
    registry.place_first(PipelineKind::Output, StemsPlugin::INFO.id);
    let recorder = Recorder::new(recordings_folder(folders.home_dir()), ui::post_recorder);
    registry.register(RecorderPlugin::new(recorder.clone()));
    // Last, so that a recording holds what is heard.
    registry.place_last(PipelineKind::Output, RecorderPlugin::INFO.id);
    #[cfg(feature = "test-plugins")]
    oxitone_core::plugins::register_test_plugins(&mut registry);
    let registry = Arc::new(registry);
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
    let [output, input] =
        PipelineKind::ALL.map(|kind| load_pipeline(&store, &registry, &state, kind));

    let window = match ui::MainWindow::new() {
        Ok(window) => window,
        Err(e) => {
            log::error!("cannot create the window: {e}");
            return ExitCode::FAILURE;
        }
    };
    let tray = match ui::Tray::new() {
        Ok(tray) => tray,
        Err(e) => {
            log::error!("cannot create the tray icon: {e}");
            return ExitCode::FAILURE;
        }
    };
    let tray_host = session.as_ref().is_some_and(|session| {
        session
            .watch_tray_host(ui::post_tray_host)
            .inspect_err(|e| log::warn!("cannot watch for a system tray: {e}"))
            .unwrap_or(false)
    });
    // Matches the desktop entry, so docks and task switchers find its icon.
    if let Err(e) = slint::set_xdg_app_id(APP_ID) {
        log::warn!("cannot set the application id: {e}");
    }
    let saver = Saver::spawn(store, Debounce::default(), |e| {
        log::error!("{e}");
        ui::post_error(format!("Saving failed: {e}"));
    });
    // One per pipeline, shared by the audio side that writes and the UI that
    // reads.
    let meters = PipelineKind::ALL.map(|_| Meters::new(registry.len()));
    let scopes = PipelineKind::ALL.map(|_| Arc::<Scope>::default());
    let pipeline_config = |kind: PipelineKind, start: &ui::PipelineStart| {
        let state = state.pipeline(kind);
        PipelineConfig {
            profile: start.profile.clone(),
            meters: meters[kind.index()].clone(),
            scope: scopes[kind.index()].clone(),
            device: state.selection(),
            enabled: state.enabled,
        }
    };
    let config = EngineConfig {
        output: pipeline_config(PipelineKind::Output, &output),
        input: pipeline_config(PipelineKind::Input, &input),
    };
    let listener = {
        let recorder = recorder.clone();
        Arc::new(move |layout: &ChannelLayout| recorder.input_processor(layout))
    };
    let engine = oxitone_pw::spawn(registry.clone(), config, listener, ui::post_event);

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

    let launcher = std::env::current_exe().ok().map(|exe| {
        autostart::launcher(
            exe,
            std::env::var_os("APPIMAGE"),
            std::env::var_os("APPDIR"),
        )
    });
    let start_hidden = options.hidden || state.start_hidden;
    let context = ui::Context {
        registry,
        saver,
        state,
        output,
        input,
        engine,
        meters,
        scopes,
        start_hidden,
        tray_host,
        autostart: Autostart::new(&config_dir, launcher.as_deref()),
        stems: stems.clone(),
        models,
        recorder: recorder.clone(),
    };
    let (engine, ui_result) = ui::run(window, tray, context);
    let engine_result = engine.shutdown();
    recorder.finish();
    // Released last, so a launch during shutdown does not start a second
    // engine next to this one.
    drop(session);
    if let Err(e) = &ui_result {
        log::error!("the UI failed: {e}");
    }
    if let Err(e) = &engine_result {
        log::error!("{e}");
    }
    let succeeded = ui_result.is_ok() && engine_result.is_ok();
    if stems.has_worker() {
        // The worker can be tuning an engine for minutes, and the drivers'
        // exit handlers must not run under it. Everything is saved by now.
        // SAFETY: ends the process at once.
        unsafe { libc::_exit(i32::from(!succeeded)) };
    }
    if succeeded {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// Panics unwind for the sake of the stem engine, whose worker catches its own
/// (D143). On every other thread one still ends the program, because it would
/// go on without that thread.
fn end_on_panic() {
    let report = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        report(info);
        if !oxitone_stems::is_engine_thread() {
            std::process::abort();
        }
    }));
}

/// A library that the packages put into `lib/oxitone`, next to `bin`.
fn bundled(library: &str) -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let path = exe.parent()?.parent()?.join("lib/oxitone").join(library);
    path.exists().then_some(path)
}

/// Where recordings go unless the user chooses another folder.
fn recordings_folder(home: &Path) -> PathBuf {
    let user = directories::UserDirs::new();
    let music = user.as_ref().and_then(|dirs| dirs.audio_dir());
    music.unwrap_or(home).join("OxiTone")
}

/// Hands over to the instance that is already running: shows its window,
/// unless this launch asked to start hidden.
fn show_running(connection: &zbus::blocking::Connection, options: &Options) -> ExitCode {
    if options.hidden {
        log::info!("OxiTone is already running");
        return ExitCode::SUCCESS;
    }
    match bus::activate_running(connection) {
        Ok(()) => {
            log::info!("OxiTone is already running; showed its window");
            ExitCode::SUCCESS
        }
        Err(e) => {
            log::error!("OxiTone is already running, but showing its window failed: {e}");
            ExitCode::FAILURE
        }
    }
}

/// A pipeline's profile list and active profile from disk, with a flat
/// profile if it cannot be read.
fn load_pipeline(
    store: &ProfileStore,
    registry: &Registry,
    state: &AppState,
    kind: PipelineKind,
) -> ui::PipelineStart {
    let profiles = store.list(kind).unwrap_or_else(|e| {
        log::error!("cannot list the {kind:?} profiles: {e}");
        Vec::new()
    });
    let profile_name = state.pipeline(kind).active_profile.clone();
    let profile = match store.load(kind, &profile_name, registry) {
        Ok(profile) => {
            log::info!("{kind:?} profile: {profile_name}");
            profile
        }
        Err(e) => {
            log::error!("cannot load {kind:?} profile {profile_name:?}, using a flat one: {e}");
            Profile::flat()
        }
    };
    ui::PipelineStart {
        profiles,
        profile_name,
        profile,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Command, String> {
        parse_args(args.iter().map(OsString::from))
    }

    #[test]
    fn parses_options() {
        assert!(matches!(parse(&[]), Ok(Command::Run(o)) if o == Options::default()));
        assert!(matches!(parse(&["--hidden"]), Ok(Command::Run(o)) if o.hidden));
        assert!(matches!(parse(&["--help"]), Ok(Command::Help)));
        assert!(matches!(parse(&["--version"]), Ok(Command::Version)));
        assert!(parse(&["--hiden"]).is_err());
    }
}
