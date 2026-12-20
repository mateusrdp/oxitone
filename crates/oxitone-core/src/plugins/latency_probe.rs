//! A plugin that only delays, for testing latency reporting. It is not part
//! of the built-in set: [`register_test_plugins`](super::register_test_plugins)
//! adds it to a registry.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::layout::ChannelLayout;
use crate::plugin::{
    ChannelSettings, Plugin, PluginControl, PluginInfo, PluginSettings, SettingsError,
};
use crate::processor::Processor;

/// Longest delay the probe allocates for, in frames.
pub const MAX_DELAY: usize = 16_384;

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct LatencyProbeSettings {
    /// Delay in frames, clamped to [`MAX_DELAY`]. Every group uses the
    /// first group's value, since a delay differing between channels would
    /// not be a latency.
    pub frames: usize,
}

pub struct LatencyProbe;

impl LatencyProbe {
    pub const INFO: PluginInfo = PluginInfo {
        id: "latency_probe",
        name: "Latency probe",
        settings_version: 1,
        bypassed_by_default: true,
    };
}

impl Plugin for LatencyProbe {
    fn info(&self) -> PluginInfo {
        Self::INFO
    }

    fn default_settings(&self) -> Box<dyn PluginSettings> {
        Box::new(LatencyProbeSettings::default())
    }

    fn decode_settings(
        &self,
        version: u32,
        value: Value,
    ) -> Result<Box<dyn PluginSettings>, SettingsError> {
        if version > Self::INFO.settings_version {
            return Err(SettingsError::Newer {
                found: version,
                supported: Self::INFO.settings_version,
            });
        }
        Ok(Box::new(serde_json::from_value::<LatencyProbeSettings>(
            value,
        )?))
    }

    fn accepts(&self, settings: &dyn PluginSettings) -> bool {
        settings.as_any().is::<LatencyProbeSettings>()
    }

    fn instantiate(
        &self,
        _sample_rate: f64,
        layout: &ChannelLayout,
        initial: ChannelSettings<'_>,
    ) -> (Box<dyn Processor>, Box<dyn PluginControl>) {
        let initial = requested(initial);
        let frames = Arc::new(AtomicUsize::new(initial));
        let processor = Delay {
            target: frames.clone(),
            // A new chain starts at its settings, so it reports them at once.
            len: initial,
            pos: 0,
            // Allocated once, here on the control side.
            lines: vec![vec![0.0; MAX_DELAY]; layout.channels()],
        };
        (Box::new(processor), Box::new(Control { frames }))
    }
}

/// The delay the settings ask for; none while bypassed.
fn requested(settings: ChannelSettings<'_>) -> usize {
    match settings {
        ChannelSettings::Bypassed => 0,
        ChannelSettings::Groups { groups, .. } => groups
            .first()
            .and_then(|g| g.as_any().downcast_ref::<LatencyProbeSettings>())
            .map_or(0, |s| s.frames.min(MAX_DELAY)),
    }
}

struct Control {
    frames: Arc<AtomicUsize>,
}

impl PluginControl for Control {
    fn apply(&mut self, settings: ChannelSettings<'_>) {
        self.frames.store(requested(settings), Ordering::Relaxed);
    }

    fn latency(&self) -> usize {
        self.frames.load(Ordering::Relaxed)
    }
}

/// A delay line per channel, as long as the delay it currently adds.
struct Delay {
    target: Arc<AtomicUsize>,
    len: usize,
    pos: usize,
    lines: Vec<Vec<f32>>,
}

impl Processor for Delay {
    fn prepare(&mut self, _sample_rate: f64, _max_frames: usize, _layout: &ChannelLayout) {}

    fn process(&mut self, buffers: &mut [&mut [f32]]) {
        let target = self.target.load(Ordering::Relaxed);
        if target != self.len {
            // A new length starts from silence.
            self.len = target;
            self.pos = 0;
            self.lines.iter_mut().for_each(|l| l.fill(0.0));
        }
        if self.len == 0 {
            return;
        }
        let frames = buffers.first().map_or(0, |b| b.len());
        for (buffer, line) in buffers.iter_mut().zip(&mut self.lines) {
            let mut pos = self.pos;
            for sample in buffer.iter_mut() {
                std::mem::swap(sample, &mut line[pos]);
                pos += 1;
                if pos == self.len {
                    pos = 0;
                }
            }
        }
        self.pos = (self.pos + frames) % self.len;
    }

    fn latency(&self) -> usize {
        self.len
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delays_by_the_requested_frames_and_reports_it() {
        let layout = ChannelLayout::parse("FL,FR");
        let settings = LatencyProbeSettings { frames: 5 };
        let groups: [&dyn PluginSettings; 1] = [&settings];
        let (mut processor, mut control) = LatencyProbe.instantiate(
            48_000.0,
            &layout,
            ChannelSettings::Groups {
                groups: &groups,
                channel_group: &[0, 0],
            },
        );
        let mut data = vec![(0..12).map(|i| i as f32 + 1.0).collect::<Vec<_>>(); 2];
        let mut slices: Vec<&mut [f32]> = data.iter_mut().map(|d| d.as_mut_slice()).collect();
        processor.process(&mut slices);
        assert_eq!(data[0][..5], [0.0; 5]);
        assert_eq!(data[0][5..], [1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0]);
        assert_eq!((processor.latency(), control.latency()), (5, 5));

        control.apply(ChannelSettings::Bypassed);
        assert_eq!(control.latency(), 0, "the control knows before the audio");
        let mut slices: Vec<&mut [f32]> = data.iter_mut().map(|d| d.as_mut_slice()).collect();
        processor.process(&mut slices);
        assert_eq!(processor.latency(), 0);
    }
}
