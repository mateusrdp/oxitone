//! Test-only view of the latency probe: its delay, plus the meter strips
//! and transfer-curve view every dynamics plugin will use.

use oxitone_core::PluginSettings;
use oxitone_core::plugins::latency_probe::DEMO_CURVE;
use oxitone_core::plugins::{LatencyProbe, LatencyProbeSettings};
use slint::ComponentHandle;

use super::{Editor, PluginUi};
use crate::ui::{LatencyProbeUi, MainWindow, TransferUi, transfer};

pub struct LatencyProbeView;

impl PluginUi for LatencyProbeView {
    fn id(&self) -> &'static str {
        LatencyProbe::INFO.id
    }

    fn bind(&self, window: &MainWindow, editor: Editor) {
        window
            .global::<LatencyProbeUi>()
            .on_set_frames(move |frames| {
                editor.edit::<LatencyProbeSettings>(|s| s.frames = frames.max(0) as usize);
            });
        // The curve is fixed, so it is rendered once.
        let scale = window.window().scale_factor();
        window
            .global::<TransferUi>()
            .set_image(transfer::render(&DEMO_CURVE, scale));
    }

    fn show(&self, window: &MainWindow, settings: &dyn PluginSettings) {
        if let Some(s) = settings.as_any().downcast_ref::<LatencyProbeSettings>() {
            window
                .global::<LatencyProbeUi>()
                .set_frames(s.frames as i32);
        }
    }
}
