//! Host-independent core of OxiTone: channel layouts and groups, the plugin
//! model and registry, the processor interface and chain, lock-free state
//! hand-over, and profile persistence. Contains no PipeWire or UI code.

pub mod apo;
pub mod controller;
pub mod groups;
pub mod handover;
pub mod layout;
pub mod meters;
pub mod plugin;
pub mod plugins;
pub mod presets;
pub mod processor;
pub mod profile;
pub mod ring;
pub mod saver;
pub mod scope;
pub mod slices;
pub mod store;
pub mod wake;

pub use controller::ChainController;
pub use groups::{ChannelGroups, Grouping, Role};
pub use handover::{StateReceiver, StateSender, handover};
pub use layout::{ChannelLayout, ChannelPosition};
pub use meters::{MeterWriter, Meters};
pub use plugin::{
    Biquad, BiquadPlugin, ChannelSettings, Plugin, PluginControl, PluginInfo, PluginSettings,
    Registry, ResponseModel, SettingsError,
};
pub use processor::{BankProcessor, Chain, Processor};
pub use profile::{PROFILE_VERSION, PluginSection, Profile, ProfileError};
pub use saver::{Debounce, Saver};
pub use scope::{Scope, ScopeWriter};
pub use slices::SliceTable;
pub use store::{
    AppState, ChosenDevice, ColorScheme, DeviceSelection, Follow, PipelineKind, PipelineState,
    ProfileStore, StoreError, VisualizerState, WindowState,
};
