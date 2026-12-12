//! OxiTone binary. At this stage (M2) it runs the output pipeline headless
//! until it receives SIGINT or SIGTERM, then removes its nodes and exits.

mod signals;

use std::process::ExitCode;

use oxitone_pw::Event;

fn main() -> ExitCode {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    let signals = match signals::TerminationSignals::block() {
        Ok(s) => s,
        Err(e) => {
            log::error!("cannot block termination signals: {e}");
            return ExitCode::FAILURE;
        }
    };

    let engine = oxitone_pw::spawn(|event| match event {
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
    });

    match signals.wait() {
        Ok(signal) => log::info!("received signal {signal}"),
        Err(e) => log::error!("waiting for signals failed: {e}"),
    }
    match engine.shutdown() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            log::error!("{e}");
            ExitCode::FAILURE
        }
    }
}
