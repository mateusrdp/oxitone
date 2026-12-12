//! Host-independent core of OxiTone: channel layouts, the processor
//! interface and chain, and lock-free state hand-over. Contains no PipeWire
//! or UI code.

pub mod handover;
pub mod layout;
pub mod processor;

pub use handover::{StateReceiver, StateSender, handover};
pub use layout::{ChannelLayout, ChannelPosition};
pub use processor::{BankProcessor, Chain, Processor};
