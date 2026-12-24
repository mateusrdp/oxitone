//! The recorder as a plugin of the output pipeline.

use std::sync::Arc;

use oxitone_core::{
    ChannelLayout, ChannelSettings, MeterWriter, Plugin, PluginControl, PluginInfo, PluginSettings,
    Processor, SettingsError,
};
use serde_json::Value;

use crate::recorder::Recorder;
use crate::settings::RecorderSettings;

pub struct RecorderPlugin(Arc<Recorder>);

impl RecorderPlugin {
    /// It is on by default, because it does nothing until a recording is
    /// started.
    pub const INFO: PluginInfo = PluginInfo {
        id: "recorder",
        name: "Recorder",
        settings_version: 1,
        bypassed_by_default: false,
    };

    pub fn new(recorder: Arc<Recorder>) -> Self {
        Self(recorder)
    }
}

impl Plugin for RecorderPlugin {
    fn info(&self) -> PluginInfo {
        Self::INFO
    }

    fn default_settings(&self) -> Box<dyn PluginSettings> {
        Box::new(RecorderSettings::default())
    }

    fn decode_settings(
        &self,
        version: u32,
        value: Value,
    ) -> Result<Box<dyn PluginSettings>, SettingsError> {
        let supported = Self::INFO.settings_version;
        if version > supported {
            return Err(SettingsError::Newer {
                found: version,
                supported,
            });
        }
        let settings: RecorderSettings = serde_json::from_value(value)?;
        Ok(Box::new(settings))
    }

    fn accepts(&self, settings: &dyn PluginSettings) -> bool {
        settings.as_any().is::<RecorderSettings>()
    }

    fn instantiate(
        &self,
        sample_rate: f64,
        layout: &ChannelLayout,
        initial: ChannelSettings<'_>,
        _meters: MeterWriter,
    ) -> (Box<dyn Processor>, Box<dyn PluginControl>) {
        self.0.apply(first_group(initial));
        let (processor, number) = self.0.attach(sample_rate, layout);
        let control = Control {
            recorder: self.0.clone(),
            number,
        };
        (Box::new(processor), Box::new(control))
    }
}

fn first_group(settings: ChannelSettings<'_>) -> Option<RecorderSettings> {
    match settings {
        ChannelSettings::Bypassed => None,
        ChannelSettings::Groups { groups, .. } => groups.first()?.as_any().downcast_ref().cloned(),
    }
}

struct Control {
    recorder: Arc<Recorder>,
    number: u64,
}

impl PluginControl for Control {
    fn apply(&mut self, settings: ChannelSettings<'_>) {
        self.recorder.apply(first_group(settings));
    }
}

impl Drop for Control {
    fn drop(&mut self) {
        self.recorder.detach(self.number);
    }
}
