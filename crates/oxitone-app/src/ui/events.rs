//! What the PipeWire thread, stem removal and the recorder report, taken into the state and
//! shown. The calls arrive on the UI thread.

use oxitone_core::{ChannelLayout, DeviceSelection, PipelineKind, PluginSettings};
use oxitone_pw::Event;
use oxitone_stems::{Notice, StemSettings, StemsPlugin};

use super::App;

impl App {
    /// Records an engine event in its pipeline's model. The window is
    /// updated only for the pipeline it shows.
    pub(super) fn on_event(&self, event: Event) {
        match event {
            Event::Device {
                kind,
                description,
                layout,
                ..
            } => {
                let regrouped = {
                    let mut model = self.model.borrow_mut();
                    let pipeline = model.pipeline_mut(kind);
                    pipeline.device_status = device_status(kind, &description, &layout);
                    let changed = pipeline.layout != layout;
                    pipeline.layout = layout;
                    if changed {
                        pipeline.regroup();
                    }
                    changed
                };
                self.with_tab(kind, |window| {
                    self.push_pipeline(window);
                    if regrouped {
                        self.push_groups(window);
                        self.refresh_plugin_state();
                    }
                });
            }
            Event::Streaming { kind, streaming } => {
                self.model.borrow_mut().pipeline_mut(kind).streaming = streaming;
                self.with_tab(kind, |window| self.push_pipeline(window));
            }
            Event::Devices { kind, devices } => {
                self.model.borrow_mut().pipeline_mut(kind).devices = devices;
                self.with_tab(kind, |window| {
                    self.push_pipeline(window);
                    self.push_devices(window);
                });
            }
            Event::Chosen {
                kind,
                previous,
                device,
            } => {
                {
                    let mut model = self.model.borrow_mut();
                    let state = model.state.pipeline_mut(kind);
                    // A selection changed in the meantime wins.
                    if state.device.as_ref() != Some(&previous) {
                        return;
                    }
                    state.set_selection(DeviceSelection::Device(device));
                }
                self.save_state();
                self.with_tab(kind, |window| self.push_devices(window));
            }
            Event::SampleRate { kind, rate } => {
                let rate = f64::from(rate);
                let changed = {
                    let mut model = self.model.borrow_mut();
                    let pipeline = model.pipeline_mut(kind);
                    std::mem::replace(&mut pipeline.rate, rate) != rate
                };
                if changed {
                    self.with_tab(kind, |_| self.refresh_plugin_state());
                }
            }
            // During a normal quit the event loop has ended before this
            // arrives, so it means the PipeWire thread ended on its own or
            // never connected.
            Event::Stopped => {
                self.show_message("Not connected to PipeWire; audio is not processed.");
            }
        }
    }

    /// Shows what stem removal does, and makes a calibrated hop a setting. It
    /// runs in the output pipeline, whichever the window shows.
    pub(super) fn on_stems(&self, notice: Notice) {
        if let Notice::Calibrated { hop_s } = notice
            && let Some(index) = self.registry.index_of(StemsPlugin::INFO.id)
        {
            let edit = &mut |settings: &mut dyn PluginSettings| {
                if let Some(s) = settings.as_any_mut().downcast_mut::<StemSettings>() {
                    s.hop_s = hop_s;
                }
            };
            self.edit_plugin_in_every_group(PipelineKind::Output, index, edit);
        }
        self.with_window(|window| self.stems.on_notice(window, &notice));
    }

    /// Shows what the recorder does, and gives it the input if it wants that.
    pub(super) fn on_recorder(&self) {
        if let Some(listen) = self.recorder.changed_input() {
            self.with_engine(|engine| engine.listen_to_input(listen));
        }
        self.with_window(|window| self.recorder.show_state(window));
    }
}

fn device_status(kind: PipelineKind, description: &str, layout: &ChannelLayout) -> String {
    let channels = layout.channels();
    let unit = if channels == 1 { "channel" } else { "channels" };
    let verb = match kind {
        PipelineKind::Output => "Playing to",
        PipelineKind::Input => "Recording from",
    };
    format!(
        "{verb} {description} · {channels} {unit} ({})",
        layout.to_property()
    )
}
