//! OxiTone binary. At this stage (M3) it runs the output pipeline headless
//! with the active profile from `$XDG_CONFIG_HOME/oxitone`. SIGUSR1 re-reads
//! `state.json` and the active profile and applies it to the running
//! pipeline; SIGINT, SIGTERM or SIGHUP remove OxiTone's nodes and exit.

mod signals;

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use oxitone_core::{PipelineKind, Profile, ProfileStore, Registry};
use oxitone_pw::{Event, OutputConfig};
use signals::{Signal, Signals};

fn main() -> ExitCode {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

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

    let output = OutputConfig {
        profile: active_output_profile(&store, &registry),
        device: None,
        enabled: true,
    };
    let engine = oxitone_pw::spawn(registry.clone(), output, |event| match event {
        Event::OutputDevice {
            description,
            layout,
            ..
        } => log::info!(
            "playing to {description} ({} channels: {})",
            layout.channels(),
            layout.to_property()
        ),
        Event::Stopped => log::info!("PipeWire thread stopped"),
        Event::Devices(_) | Event::SampleRate(_) => {}
    });

    loop {
        match signals.wait() {
            Ok(Signal::Reload) => {
                if engine
                    .set_profile(active_output_profile(&store, &registry))
                    .is_err()
                {
                    break;
                }
            }
            Ok(Signal::Terminate(signal)) => {
                log::info!("received signal {signal}");
                break;
            }
            Err(e) => {
                log::error!("waiting for signals failed: {e}");
                break;
            }
        }
    }
    match engine.shutdown() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            log::error!("{e}");
            ExitCode::FAILURE
        }
    }
}

/// `$XDG_CONFIG_HOME/oxitone`, defaulting to `~/.config/oxitone`.
fn config_root() -> Option<PathBuf> {
    directories::BaseDirs::new().map(|dirs| dirs.config_dir().join("oxitone"))
}

/// The output pipeline's active profile, or a flat one if it cannot be read.
fn active_output_profile(store: &ProfileStore, registry: &Registry) -> Profile {
    let name = match store.load_state() {
        Ok(state) => state.output.active_profile,
        Err(e) => {
            log::error!("cannot read the state: {e}");
            return Profile::flat();
        }
    };
    match store.load(PipelineKind::Output, &name, registry) {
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
