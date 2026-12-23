//! Stem removal view: an amount per instrument, the engine's settings, the
//! delay they give, what the engine is doing, and the models' downloads.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use oxitone_core::PluginSettings;
use oxitone_stems::{
    CardCheck, EngineKind, Model, Notice, Status, StemHost, StemSettings, StemsPlugin, WINDOWS,
    cuda_toolkit, window_s,
};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use super::{Editor, PluginUi};
use crate::model::{self, Download, Progress, State};
use crate::ui::history::Control;
use crate::ui::{MainWindow, StemNotice, StemRemovalUi};

/// The latest download of one model.
#[derive(Default)]
struct Transfer {
    /// While it runs.
    download: Option<Download>,
    percent: u8,
    /// Why it failed.
    failure: Option<String>,
}

pub struct StemRemovalView {
    host: Arc<StemHost>,
    /// Where each model is or will be.
    models: HashMap<Model, PathBuf>,
    /// CUDA is offered only where its toolkit is.
    engines: Vec<EngineKind>,
    /// Those of the shown channel group, for the delay and the status.
    settings: Cell<StemSettings>,
    /// Whether the view was ever open. Before that nobody needs to know about
    /// the graphics card, and looking loads its driver.
    opened: Cell<bool>,
    /// They go on when another model is chosen.
    transfers: RefCell<HashMap<Model, Transfer>>,
}

impl StemRemovalView {
    pub fn new(host: Arc<StemHost>, models: HashMap<Model, PathBuf>) -> Self {
        let mut engines = vec![EngineKind::Vulkan, EngineKind::Cpu];
        if cuda_toolkit().is_some() {
            engines.insert(0, EngineKind::Cuda);
        }
        StemRemovalView {
            host,
            models,
            engines,
            settings: Cell::default(),
            opened: Cell::default(),
            transfers: RefCell::default(),
        }
    }

    /// Something changed in the engine or in the stream's format.
    pub fn on_notice(&self, window: &MainWindow, _notice: &Notice) {
        self.show_state(window);
    }

    pub fn on_download(&self, window: &MainWindow, model: Model, progress: Progress) {
        let mut transfers = self.transfers.borrow_mut();
        let number = |t: &Transfer| t.download.as_ref().map(Download::number);
        let running = transfers.get_mut(&model);
        if let Some(transfer) = running.filter(|t| number(t) == Some(progress.download)) {
            match &progress.state {
                State::Percent(percent) => transfer.percent = *percent,
                State::Done | State::Cancelled => transfer.download = None,
                State::Failed(error) => {
                    transfer.download = None;
                    transfer.failure = Some(error.clone());
                }
            }
        } else if progress.state != State::Done {
            // One that was cancelled says so late. If it was done first, the
            // model is there all the same.
            return;
        }
        drop(transfers);
        let waiting = matches!(self.host.status(), Status::ModelMissing | Status::Failed(_));
        if progress.state == State::Done && waiting {
            self.host.retry();
        }
        if model == self.settings.get().model {
            self.show_state(window);
        }
    }

    fn start_download(&self, window: &MainWindow) {
        let model = self.settings.get().model;
        let report = move |progress| crate::ui::post_download(model, progress);
        let download = Download::start(model::source(model), self.models[&model].clone(), report);
        let transfer = Transfer {
            download: Some(download),
            ..Transfer::default()
        };
        self.transfers.borrow_mut().insert(model, transfer);
        self.show_state(window);
    }

    fn show_delay(&self, window: &MainWindow, settings: &StemSettings) {
        let delay = self.host.delay_s(settings);
        let text = delay.map_or("No delay".into(), |s| format!("Delay {:.0} ms", s * 1e3));
        window.global::<StemRemovalUi>().set_delay(text.into());
    }

    fn show_state(&self, window: &MainWindow) {
        let ui = window.global::<StemRemovalUi>();
        let status = self.host.status();
        let settings = self.settings.get();
        self.show_delay(window, &settings);
        let missing = status == Status::ModelMissing || !self.models[&settings.model].exists();
        let transfers = self.transfers.borrow();
        let transfer = transfers.get(&settings.model);
        let downloading = transfer.is_some_and(|transfer| transfer.download.is_some());
        let percent = transfer.map_or(0, |transfer| transfer.percent);
        ui.set_progress(f32::from(percent) / 100.0);
        let (text, notice) = match transfer.and_then(|transfer| transfer.failure.as_ref()) {
            _ if downloading => (
                format!("Downloading the {} model…", kind(settings.model)),
                StemNotice::Busy,
            ),
            Some(error) if missing => (format!("Download failed: {error}"), StemNotice::Error),
            _ if missing => describe(&Status::ModelMissing, &settings, 1.0),
            _ => describe(
                &status,
                &settings,
                settings.hop_s * self.host.pairs() as f64,
            ),
        };
        ui.set_status(text.into());
        ui.set_notice(notice);
        ui.set_needs_model(missing);
        ui.set_downloading(downloading);
        ui.set_can_retry(!missing && matches!(status, Status::Failed(_)));
        ui.set_can_fit(matches!(status, Status::TooSlow { .. }));
        let runs = matches!(status, Status::Running | Status::TooSlow { .. });
        ui.set_can_calibrate(runs);
        let opened = self.opened.get();
        let warning = opened.then(|| self.host.check_card(settings.engine));
        let warning = warning.flatten();
        let warning = warning.and_then(|check| card_warning(&check, settings.engine));
        ui.set_card_warning(warning.unwrap_or_default().into());
    }

    /// The settings with the lengths that the sliders show.
    fn with_lengths(&self, ui: &StemRemovalUi<'_>) -> StemSettings {
        let seconds = |ms: f32| f64::from(ms).round() / 1e3;
        StemSettings {
            hop_s: seconds(ui.get_hop()),
            lookahead_s: seconds(ui.get_lookahead()),
            crossfade_s: seconds(ui.get_crossfade()),
            ..self.settings.get()
        }
        .clamped()
    }
}

fn kind(model: Model) -> &'static str {
    match model {
        Model::SixStems => "six-stem",
        Model::FourStems => "four-stem",
    }
}

fn origin(model: Model) -> String {
    format!(
        "The {} model ({}, {:.0} MB) comes from its author's page on huggingface.co and is checked \
         after the download. It is not part of OxiTone. Its licence is unclear and probably does \
         not allow commercial use.",
        kind(model),
        model.name(),
        model::source(model).size as f64 / 1e6,
    )
}

fn name(kind: EngineKind) -> &'static str {
    match kind {
        EngineKind::Cuda => "CUDA (Nvidia)",
        EngineKind::Vulkan => "Vulkan",
        EngineKind::Cpu => "CPU",
    }
}

fn note(kind: EngineKind) -> &'static str {
    match kind {
        EngineKind::Cuda => {
            "The fastest. Its results differ from the original program's by up to 0.003, which is \
             far below what separation itself leaves behind. The first start with a window tunes \
             it for up to 9 minutes."
        }
        EngineKind::Vulkan => {
            "Tested on one Nvidia card only. AMD and Intel GPUs are untested: they may work, and \
             an engine that calculates wrongly is refused. The first start with a window takes \
             up to 2 minutes."
        }
        EngineKind::Cpu => "Runs without a GPU, with the longest delay and a high load.",
    }
}

/// What the user has to know about the graphics card before using it.
fn card_warning(check: &CardCheck, engine: EngineKind) -> Option<String> {
    match check {
        CardCheck::Tested => None,
        CardCheck::Untested(card) => Some(format!(
            "OxiTone has not been tested on this graphics card: {card}. It may work, and an \
             engine that calculates wrongly is refused. The CPU engine is the better tested way."
        )),
        CardCheck::Unusable(reason) => Some(format!(
            "{} cannot be used: {reason}. The CPU engine needs no graphics card.",
            name(engine)
        )),
    }
}

/// `hop_s` is that of all channels together.
fn describe(status: &Status, settings: &StemSettings, hop_s: f64) -> (String, StemNotice) {
    let original = "The original plays meanwhile.";
    match status {
        Status::Off => (
            "Off. The engine is loaded when the plugin is switched on.".into(),
            StemNotice::Quiet,
        ),
        Status::ModelMissing => (
            format!(
                "The {} model is missing. The original plays.",
                kind(settings.model)
            ),
            StemNotice::Warning,
        ),
        Status::Loading(EngineKind::Cuda) => (
            format!("Loading CUDA. The first start can take up to 9 minutes. {original}"),
            StemNotice::Busy,
        ),
        Status::Loading(EngineKind::Vulkan) => (
            format!("Loading Vulkan. The first start can take up to 2 minutes. {original}"),
            StemNotice::Busy,
        ),
        Status::Loading(EngineKind::Cpu) => (
            format!("Loading the CPU engine. {original}"),
            StemNotice::Busy,
        ),
        Status::Settling => (
            format!(
                "Settling, about {:.0} s of playback. {original}",
                30.0 * hop_s
            ),
            StemNotice::Busy,
        ),
        Status::Running if !settings.removes() => {
            ("Running. Nothing is removed yet.".into(), StemNotice::Good)
        }
        Status::Running => ("Running.".into(), StemNotice::Good),
        Status::TooSlow { shortest_hop_s } => (
            format!(
                "Too slow for this hop, so the original comes through at times. The shortest that \
                 fits is {:.0} ms.",
                shortest_hop_s * 1e3
            ),
            StemNotice::Warning,
        ),
        Status::Calibrating => (
            format!("Calibrating, about {:.0} s of playback.", 100.0 * hop_s),
            StemNotice::Busy,
        ),
        Status::Failed(reason) => (
            format!("Failed, the original plays: {reason}"),
            StemNotice::Error,
        ),
    }
}

impl PluginUi for Rc<StemRemovalView> {
    fn id(&self) -> &'static str {
        StemsPlugin::INFO.id
    }

    fn bind(&self, window: &MainWindow, editor: Editor) {
        let ui = window.global::<StemRemovalUi>();
        let strings = |items: Vec<SharedString>| ModelRc::new(VecModel::from(items));
        ui.set_windows(strings(
            WINDOWS
                .map(|w| format!("{} s", window_s(w)).into())
                .to_vec(),
        ));
        ui.set_models(strings(vec!["Six stems".into(), "Four stems".into()]));
        ui.on_set_amount({
            let editor = editor.clone();
            move |stem, percent| {
                let amount = f64::from(percent).round() / 100.0;
                let Some(index) = (oxitone_stems::STEMS.iter()).position(|name| stem == *name)
                else {
                    return;
                };
                let control = Control::new("remove", index as i32);
                editor.adjust::<StemSettings>(control, |s| {
                    let mut amounts = s.remove.amounts();
                    amounts[index] = amount;
                    s.remove = oxitone_stems::Removal::from_amounts(amounts);
                });
            }
        });
        let index = |i: i32| usize::try_from(i).unwrap_or_default();
        ui.on_set_model({
            let editor = editor.clone();
            move |i| {
                let Some(&model) = Model::ALL.get(index(i)) else {
                    return;
                };
                editor.edit_every_group::<StemSettings>(|s| *s = s.with_model(model));
            }
        });
        ui.on_restore_defaults({
            let editor = editor.clone();
            move || editor.edit_every_group::<StemSettings>(|s| *s = s.restored())
        });
        let set_engine = {
            let editor = editor.clone();
            move |engine| {
                editor.edit_every_group::<StemSettings>(|s| {
                    if s.engine != engine {
                        // The hop depends on the engine's speed.
                        s.hop_s = StemSettings::defaults(engine, s.model).hop_s;
                        s.engine = engine;
                        *s = s.clamped();
                    }
                });
            }
        };
        ui.on_set_engine({
            let (view, set_engine) = (self.clone(), set_engine.clone());
            move |i| {
                // The last entry can be an engine that is not on offer.
                if let Some(&engine) = view.engines.get(index(i)) {
                    set_engine(engine);
                }
            }
        });
        ui.on_use_cpu(move || set_engine(EngineKind::Cpu));
        ui.on_set_window({
            let editor = editor.clone();
            move |i| {
                editor.edit_every_group::<StemSettings>(|s| {
                    s.window_s = WINDOWS.get(index(i)).map_or(s.window_s, |w| window_s(*w));
                    *s = s.clamped();
                });
            }
        });
        ui.on_set_shifts({
            let editor = editor.clone();
            move |i| {
                editor.edit_every_group::<StemSettings>(|s| {
                    s.shifts = index(i) + 1;
                    *s = s.clamped();
                });
            }
        });
        let weak = window.as_weak();
        let with_window = move |f: &dyn Fn(&MainWindow)| {
            if let Some(window) = weak.upgrade() {
                f(&window);
            }
        };
        ui.on_preview({
            let (view, with_window) = (self.clone(), with_window.clone());
            move || {
                with_window(&|window| {
                    let settings = view.with_lengths(&window.global::<StemRemovalUi>());
                    view.show_delay(window, &settings);
                });
            }
        });
        ui.on_set_lengths({
            let (view, editor, with_window) = (self.clone(), editor.clone(), with_window.clone());
            move || {
                with_window(&|window| {
                    let new = view.with_lengths(&window.global::<StemRemovalUi>());
                    editor.edit_every_group::<StemSettings>(|s| {
                        s.hop_s = new.hop_s;
                        s.lookahead_s = new.lookahead_s;
                        s.crossfade_s = new.crossfade_s;
                    });
                });
                // A slider can show what does not fit.
                editor.refresh();
            }
        });
        ui.on_fit({
            let (view, editor) = (self.clone(), editor.clone());
            move || {
                if let Status::TooSlow { shortest_hop_s } = view.host.status() {
                    editor.edit_every_group::<StemSettings>(|s| {
                        s.hop_s = shortest_hop_s;
                        *s = s.clamped();
                    });
                }
            }
        });
        let host = self.host.clone();
        ui.on_calibrate(move || host.calibrate());
        let host = self.host.clone();
        ui.on_retry(move || host.retry());
        ui.on_download({
            let (view, with_window) = (self.clone(), with_window.clone());
            move || with_window(&|window| view.start_download(window))
        });
        let view = self.clone();
        ui.on_cancel_download(move || {
            let model = view.settings.get().model;
            view.transfers.borrow_mut().remove(&model);
            with_window(&|window| view.show_state(window));
        });
        ui.on_checkpoint(move || editor.checkpoint());
    }

    fn show(&self, window: &MainWindow, settings: &dyn PluginSettings) {
        let Some(s) = settings.as_any().downcast_ref::<StemSettings>() else {
            return;
        };
        self.settings.set(*s);
        self.opened.set(true);
        let ui = window.global::<StemRemovalUi>();
        let r = &s.remove;
        let percent = |amount: f64| (100.0 * amount) as f32;
        ui.set_vocals(percent(r.vocals));
        ui.set_drums(percent(r.drums));
        ui.set_bass(percent(r.bass));
        ui.set_guitar(percent(r.guitar));
        ui.set_piano(percent(r.piano));
        ui.set_other(percent(r.other));

        let model = Model::ALL.iter().position(|model| *model == s.model);
        ui.set_model(model.unwrap_or_default() as i32);
        ui.set_has_guitar_and_piano(s.model.stems().contains(&"guitar"));
        ui.set_model_source(origin(s.model).into());

        let mut engines: Vec<SharedString> =
            self.engines.iter().map(|kind| name(*kind).into()).collect();
        let index = self.engines.iter().position(|kind| *kind == s.engine);
        if index.is_none() {
            // From a profile made on another machine.
            engines.push(format!("{} (not available)", name(s.engine)).into());
        }
        ui.set_engine(index.unwrap_or(engines.len() - 1) as i32);
        ui.set_engines(ModelRc::new(VecModel::from(engines)));
        ui.set_engine(index.unwrap_or(self.engines.len()) as i32);
        ui.set_engine_note(match self.engines.contains(&EngineKind::Cuda) {
            true => note(s.engine).into(),
            false => format!(
                "{} CUDA needs Nvidia's toolkit, which was not found.",
                note(s.engine)
            )
            .into(),
        });

        let window_index = WINDOWS
            .iter()
            .position(|w| (window_s(*w) - s.window_s).abs() < 0.05);
        ui.set_window(window_index.unwrap_or(2) as i32);
        ui.set_shifts(s.shifts as i32 - 1);
        let longest = StemSettings { hop_s: 3.0, ..*s };
        ui.set_max_hop((longest.clamped().hop_s * 1e3) as f32);
        ui.set_hop((s.hop_s * 1e3) as f32);
        ui.set_lookahead((s.lookahead_s * 1e3) as f32);
        ui.set_crossfade((s.crossfade_s * 1e3) as f32);
        self.show_state(window);
    }

    fn edited(&self, window: &MainWindow, settings: &dyn PluginSettings) {
        let Some(new) = settings.as_any().downcast_ref::<StemSettings>() else {
            return;
        };
        let old = self.settings.replace(*new);
        if (StemSettings {
            remove: old.remove,
            ..*new
        }) == old
        {
            // A drag of an amount: its slider shows it already.
            self.show_state(window);
        } else {
            self.show(window, settings);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_cards_that_nobody_tested_are_warned_about() {
        let warning = |check| card_warning(&check, EngineKind::Vulkan);
        assert_eq!(warning(CardCheck::Tested), None);
        let text = warning(CardCheck::Untested("Radeon RX 7900".into())).unwrap();
        assert!(text.contains("Radeon RX 7900") && text.contains("CPU engine"));
        let text = warning(CardCheck::Unusable("no card".into())).unwrap();
        assert!(text.contains("no card") && text.contains("CPU engine"));
    }
}
