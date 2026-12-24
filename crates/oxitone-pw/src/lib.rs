//! PipeWire integration for OxiTone: the main loop on its own thread, a safe
//! `pw_filter` wrapper, registry and default-device tracking, the virtual
//! devices and the links between them.

mod card;
mod device;
mod engine;
mod filter;
mod graph;
mod owned;
mod pipeline;
mod rate;
mod tap;
mod volume;

pub use engine::{Device, EngineConfig, EngineHandle, Event, PipelineConfig, spawn};
pub use tap::InputListener;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("PipeWire: {0}")]
    PipeWire(#[from] pipewire::Error),
    #[error("cannot create {0}")]
    Create(&'static str),
    #[error("cannot create the rate signal: {0}")]
    RateSignal(std::io::Error),
    #[error("cannot connect filter (error {0})")]
    Connect(i32),
    #[error("node name contains a NUL byte")]
    InvalidName,
    #[error("the PipeWire thread panicked")]
    ThreadPanicked,
    #[error("the PipeWire thread has stopped")]
    Stopped,
}
