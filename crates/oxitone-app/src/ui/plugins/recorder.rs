//! Recorder view: starting and stopping, how the recording goes, and what the
//! file is to be.
//!
//! UNTESTED: choosing a folder.
//! - Done: the dialog's folder goes into the profile.
//! - Known: recordings go to a folder that is in the profile.
//! - Unknown: the dialog itself, with the portals of KDE and GNOME.
//! - Left: choose a folder on a desktop and record into it.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use oxitone_core::PluginSettings;
use oxitone_recorder::{
    Bitrate, Depth, Format, Progress, Recorder, RecorderPlugin, RecorderSettings, Status,
};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use super::{Editor, PluginUi, chosen, position, spawn_dialog};
use crate::ui::{MainWindow, RecorderUi};

pub struct RecorderView {
    recorder: Arc<Recorder>,
    /// The settings on show, for what their choices mean.
    settings: RefCell<RecorderSettings>,
    /// Whether the engine was last told to give the input.
    has_input: Cell<bool>,
}

impl RecorderView {
    pub fn new(recorder: Arc<Recorder>) -> Self {
        RecorderView {
            recorder,
            settings: RefCell::default(),
            has_input: Cell::default(),
        }
    }

    /// Whether the recorder now wants the input's audio, if that is news.
    pub fn changed_input(&self) -> Option<bool> {
        let wants_input = self.recorder.wants_input();
        (self.has_input.replace(wants_input) != wants_input).then_some(wants_input)
    }

    /// Shows what the recorder is doing.
    pub fn show_state(&self, window: &MainWindow) {
        let ui = window.global::<RecorderUi>();
        let status = self.recorder.status();
        let is_ready = self.recorder.is_ready();
        ui.set_ready(is_ready);
        ui.set_recording(self.recorder.is_recording());
        ui.set_failed(matches!(status, Status::Failed(_)));
        ui.set_status(describe(&status, is_ready).into());
        let file = match &status {
            Status::Recording(Some(progress)) | Status::Saved(progress) => {
                progress.file.display().to_string()
            }
            _ => String::new(),
        };
        ui.set_file(file.into());
    }
}

fn describe(status: &Status, is_ready: bool) -> String {
    match status {
        Status::Recording(None) => "Recording".into(),
        Status::Recording(Some(progress)) => format!("Recording, {}", length(progress)),
        Status::Saving => "Saving…".into(),
        Status::Saved(progress) => format!("Saved, {}", length(progress)),
        Status::Failed(reason) => format!("Failed: {reason}"),
        _ if !is_ready => "Turn on the output and this plugin to record.".into(),
        Status::Empty => "Nothing was played, so there is no file.".into(),
        Status::Idle => "Ready to record what is played.".into(),
    }
}

fn length(progress: &Progress) -> String {
    let seconds = progress.seconds as u64;
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    let time = match hours {
        0 => format!("{minutes}:{seconds:02}"),
        _ => format!("{hours}:{minutes:02}:{seconds:02}"),
    };
    if progress.lost_seconds > 0.0 {
        let lost = progress.lost_seconds;
        return format!("{time}. {lost:.1} s are missing, because the disk was too slow");
    }
    time
}

fn name(format: Format) -> &'static str {
    match format {
        Format::Wav => "WAV",
        Format::Flac => "FLAC",
        Format::Mp3 => "MP3",
        Format::Ogg => "Ogg Vorbis",
    }
}

fn note(format: Format) -> &'static str {
    match format {
        Format::Wav => "Uncompressed. Every channel is kept.",
        Format::Flac => {
            "Compressed without loss, to about half of WAV or less. Up to eight channels."
        }
        Format::Mp3 => {
            "Compressed with loss, at a constant bit rate. Plays everywhere. Surround is mixed \
             down to stereo without the subwoofer channel."
        }
        Format::Ogg => {
            "Compressed with loss, at a constant quality. The bit rate is about that of stereo, \
             and depends on the music. Every channel is kept."
        }
    }
}

fn depth_name(depth: Depth) -> SharedString {
    match depth {
        Depth::Int16 | Depth::Int24 => format!("{} bits", depth.bits()).into(),
        Depth::Float32 => "32 bits, floating point".into(),
    }
}

/// The choices of quality that a format has.
fn qualities(format: Format) -> Vec<SharedString> {
    match format.depths() {
        [] => Bitrate::ALL
            .iter()
            .map(|bitrate| format!("{} kbit/s", bitrate.kbps()).into())
            .collect(),
        depths => depths.iter().copied().map(depth_name).collect(),
    }
}

impl PluginUi for Rc<RecorderView> {
    fn id(&self) -> &'static str {
        RecorderPlugin::INFO.id
    }

    fn bind(&self, window: &MainWindow, editor: Editor) {
        let ui = window.global::<RecorderUi>();
        let formats: Vec<SharedString> = Format::ALL.map(|format| name(format).into()).into();
        ui.set_formats(ModelRc::new(VecModel::from(formats)));
        let recorder = self.recorder.clone();
        ui.on_start(move || recorder.start());
        let recorder = self.recorder.clone();
        ui.on_stop(move || recorder.stop());
        ui.on_set_format({
            let editor = editor.clone();
            move |index| {
                if let Some(format) = chosen(&Format::ALL, index) {
                    editor.edit_every_group::<RecorderSettings>(|s| s.format = format);
                }
            }
        });
        ui.on_set_quality({
            let (view, editor) = (self.clone(), editor.clone());
            move |index| {
                let depth = chosen(view.settings.borrow().format.depths(), index);
                let bitrate = chosen(&Bitrate::ALL, index);
                editor.edit_every_group::<RecorderSettings>(|s| match s.format {
                    Format::Wav | Format::Flac => s.depth = depth.unwrap_or(s.depth),
                    Format::Mp3 | Format::Ogg => s.bitrate = bitrate.unwrap_or(s.bitrate),
                });
            }
        });
        ui.on_set_include_input({
            let editor = editor.clone();
            move |include| {
                editor.edit_every_group::<RecorderSettings>(|s| s.include_input = include);
            }
        });
        ui.on_choose_folder({
            let view = self.clone();
            move || {
                let editor = editor.pinned();
                let folder = view.recorder.folder(&view.settings.borrow());
                spawn_dialog(async move {
                    let dialog = rfd::AsyncFileDialog::new()
                        .set_title("Folder for recordings")
                        .set_directory(folder);
                    let Some(folder) = dialog.pick_folder().await else {
                        return;
                    };
                    let Some(folder) = folder.path().to_str() else {
                        log::error!("the profile cannot store the folder {:?}", folder.path());
                        return;
                    };
                    editor.edit_every_group::<RecorderSettings>(|s| {
                        s.folder = Some(folder.to_owned());
                    });
                });
            }
        });
    }

    fn show(&self, window: &MainWindow, settings: &dyn PluginSettings) {
        let Some(s) = settings.as_any().downcast_ref::<RecorderSettings>() else {
            return;
        };
        self.settings.replace(s.clone());
        let ui = window.global::<RecorderUi>();
        ui.set_format(position(&Format::ALL, &s.format));
        ui.set_format_note(note(s.format).into());
        ui.set_qualities(ModelRc::new(VecModel::from(qualities(s.format))));
        ui.set_quality(match s.format.depths() {
            [] => position(&Bitrate::ALL, &s.bitrate),
            depths => position(depths, &s.effective_depth()),
        });
        ui.set_include_input(s.include_input);
        ui.set_folder(self.recorder.folder(s).display().to_string().into());
        self.show_state(window);
    }

    fn edited(&self, window: &MainWindow, settings: &dyn PluginSettings) {
        self.show(window, settings);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn progress(seconds: f64, lost_seconds: f64) -> Progress {
        Progress {
            file: "a.flac".into(),
            seconds,
            lost_seconds,
        }
    }

    #[test]
    fn lengths_read_like_a_clock() {
        assert_eq!(length(&progress(65.9, 0.0)), "1:05");
        assert_eq!(length(&progress(3725.0, 0.0)), "1:02:05");
        assert!(length(&progress(5.0, 0.25)).starts_with("0:05. 0.2 s are missing"));
    }

    #[test]
    fn every_format_offers_its_own_qualities() {
        assert_eq!(qualities(Format::Wav).len(), 3);
        assert_eq!(qualities(Format::Flac), ["16 bits", "24 bits"]);
        assert_eq!(qualities(Format::Mp3), qualities(Format::Ogg));
        assert_eq!(qualities(Format::Mp3)[3], "320 kbit/s");
    }
}
