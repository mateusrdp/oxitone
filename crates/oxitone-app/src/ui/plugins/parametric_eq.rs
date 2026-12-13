//! Parametric EQ view: the editable curve, the band table, the preamp, and
//! Equalizer APO / AutoEQ import and export.

use std::rc::Rc;

use oxitone_core::plugins::ParametricEq;
use oxitone_core::{BiquadPlugin, PluginSettings, apo};
use oxitone_dsp::{FilterKind, ParametricBand, ParametricSettings};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

use super::{Editor, PluginUi};
use crate::ui::curves::{MAX_FREQ, MIN_FREQ, x_for, y_for};
use crate::ui::history::Control;
use crate::ui::{BandRow, Hit, MainWindow, ParametricEqUi};

const MAX_GAIN: f64 = 24.0;
const MIN_Q: f64 = 0.1;
const MAX_Q: f64 = 40.0;

const KIND_NAMES: [&str; 8] = [
    "Bell",
    "Low shelf",
    "High shelf",
    "Low pass",
    "High pass",
    "Notch",
    "Band pass",
    "All pass",
];

#[derive(Default)]
pub struct ParametricEqView {
    /// Kept so edits update rows in place: replacing the model while a
    /// handle is dragged would recreate the handle under the pointer.
    rows: Rc<VecModel<BandRow>>,
}

fn kind_index(kind: FilterKind) -> i32 {
    FilterKind::ALL.iter().position(|&k| k == kind).unwrap_or(0) as i32
}

/// Rounds to `digits` significant digits, so dragged values stay readable.
fn round_significant(value: f64, digits: i32) -> f64 {
    if value == 0.0 {
        return 0.0;
    }
    let scale = 10f64.powi(digits - 1 - value.abs().log10().floor() as i32);
    (value * scale).round() / scale
}

fn clamp_freq(freq: f32) -> f64 {
    round_significant(f64::from(freq).clamp(MIN_FREQ, MAX_FREQ), 4)
}

fn clamp_gain(gain: f32) -> f64 {
    (f64::from(gain).clamp(-MAX_GAIN, MAX_GAIN) * 10.0).round() / 10.0
}

fn clamp_q(q: f32) -> f64 {
    round_significant(f64::from(q).clamp(MIN_Q, MAX_Q), 3)
}

fn format_value(value: f64) -> SharedString {
    // Shortest representation of the already rounded value.
    format!("{value}").into()
}

fn row(band: &ParametricBand) -> BandRow {
    BandRow {
        kind: kind_index(band.kind),
        freq: band.freq as f32,
        gain: band.gain_db as f32,
        q: band.q as f32,
        freq_text: format_value(band.freq),
        gain_text: format_value(band.gain_db),
        q_text: format_value(band.q),
        enabled: band.enabled,
        solo: band.solo,
        uses_gain: band.kind.uses_gain(),
    }
}

impl ParametricEqView {
    fn sync(&self, window: &MainWindow, settings: &ParametricSettings) {
        let rows: Vec<BandRow> = settings.bands.iter().map(row).collect();
        if rows.len() == self.rows.row_count() {
            for (i, row) in rows.into_iter().enumerate() {
                if self.rows.row_data(i).as_ref() != Some(&row) {
                    self.rows.set_row_data(i, row);
                }
            }
        } else {
            self.rows.set_vec(rows);
        }
        let ui = window.global::<ParametricEqUi>();
        ui.set_preamp(settings.preamp_db as f32);
        if ui.get_selected() >= settings.bands.len() as i32 {
            ui.set_selected(settings.bands.len() as i32 - 1);
        }
    }
}

/// Band edits from the view, applied to band `index` if it exists.
fn edit_band(editor: &Editor, index: i32, f: impl FnOnce(&mut ParametricBand)) {
    editor.edit::<ParametricSettings>(|s| apply_to_band(s, index, f));
}

/// Continuous band adjustments (drag, scroll, pinch, nudge keys and typed
/// values, which the view separates with checkpoints).
fn adjust_band(
    editor: &Editor,
    control: &'static str,
    index: i32,
    f: impl FnOnce(&mut ParametricBand),
) {
    editor
        .adjust::<ParametricSettings>(Control::new(control, index), |s| apply_to_band(s, index, f));
}

fn apply_to_band(s: &mut ParametricSettings, index: i32, f: impl FnOnce(&mut ParametricBand)) {
    if let Some(band) = usize::try_from(index).ok().and_then(|i| s.bands.get_mut(i)) {
        f(band);
    }
}

impl PluginUi for ParametricEqView {
    fn id(&self) -> &'static str {
        ParametricEq::INFO.id
    }

    fn bind(&self, window: &MainWindow, editor: Editor) {
        let ui = window.global::<ParametricEqUi>();
        ui.set_bands(ModelRc::from(self.rows.clone()));
        let kinds: Vec<SharedString> = KIND_NAMES.iter().map(|&k| k.into()).collect();
        ui.set_kinds(ModelRc::from(Rc::new(VecModel::from(kinds))));
        ui.set_max_gain(MAX_GAIN as f32);
        ui.set_min_q(MIN_Q as f32);
        ui.set_max_q(MAX_Q as f32);

        window
            .global::<Hit>()
            .on_find(|bands, preamp, px, py, width, height, radius| {
                let (width, height) = (f64::from(width), f64::from(height));
                let r2 = f64::from(radius).powi(2);
                bands
                    .iter()
                    .enumerate()
                    .map(|(i, b)| {
                        let gain = (if b.uses_gain { b.gain } else { 0.0 }) + preamp;
                        let dx = x_for(f64::from(b.freq), width) - f64::from(px);
                        let dy = y_for(f64::from(gain), height) - f64::from(py);
                        (i, dx * dx + dy * dy)
                    })
                    .filter(|&(_, d2)| d2 <= r2)
                    .min_by(|a, b| a.1.total_cmp(&b.1))
                    .map_or(-1, |(i, _)| i as i32)
            });

        ui.on_set_freq_gain({
            let editor = editor.clone();
            move |i, freq, gain| {
                adjust_band(&editor, "position", i, |b| {
                    b.freq = clamp_freq(freq);
                    if b.kind.uses_gain() {
                        b.gain_db = clamp_gain(gain);
                    }
                })
            }
        });
        ui.on_set_freq({
            let editor = editor.clone();
            move |i, freq| adjust_band(&editor, "freq", i, |b| b.freq = clamp_freq(freq))
        });
        ui.on_set_gain({
            let editor = editor.clone();
            move |i, gain| {
                adjust_band(&editor, "gain", i, |b| {
                    if b.kind.uses_gain() {
                        b.gain_db = clamp_gain(gain);
                    }
                })
            }
        });
        ui.on_set_q({
            let editor = editor.clone();
            move |i, q| adjust_band(&editor, "q", i, |b| b.q = clamp_q(q))
        });
        ui.on_set_kind({
            let editor = editor.clone();
            move |i, kind| {
                if let Some(&kind) = usize::try_from(kind)
                    .ok()
                    .and_then(|k| FilterKind::ALL.get(k))
                {
                    edit_band(&editor, i, |b| b.kind = kind);
                }
            }
        });
        ui.on_set_enabled({
            let editor = editor.clone();
            move |i, enabled| edit_band(&editor, i, |b| b.enabled = enabled)
        });
        ui.on_set_solo({
            let editor = editor.clone();
            move |i, solo| edit_band(&editor, i, |b| b.solo = solo)
        });
        ui.on_add_band({
            let (editor, window) = (editor.clone(), window.as_weak());
            move |freq, gain| {
                let mut index = 0;
                editor.edit::<ParametricSettings>(|s| {
                    s.bands.push(ParametricBand::new(
                        FilterKind::Bell,
                        clamp_freq(freq),
                        clamp_gain(gain),
                        1.0,
                    ));
                    index = s.bands.len() - 1;
                });
                if let Some(window) = window.upgrade() {
                    window.global::<ParametricEqUi>().set_selected(index as i32);
                }
            }
        });
        ui.on_remove_band({
            let editor = editor.clone();
            move |i| {
                editor.edit::<ParametricSettings>(|s| {
                    if let Ok(i) = usize::try_from(i)
                        && i < s.bands.len()
                    {
                        s.bands.remove(i);
                    }
                })
            }
        });
        ui.on_set_preamp({
            let editor = editor.clone();
            move |preamp| {
                editor.adjust::<ParametricSettings>(Control::new("preamp", 0), |s| {
                    s.preamp_db = clamp_gain(preamp)
                })
            }
        });
        ui.on_checkpoint({
            let editor = editor.clone();
            move || editor.checkpoint()
        });
        ui.on_refresh({
            let editor = editor.clone();
            move || editor.refresh()
        });
        ui.on_dismiss_warnings({
            let window = window.as_weak();
            move || {
                if let Some(window) = window.upgrade() {
                    window
                        .global::<ParametricEqUi>()
                        .set_warnings(ModelRc::default());
                }
            }
        });
        ui.on_import_file({
            let (editor, window) = (editor.clone(), window.as_weak());
            move || {
                let (editor, window) = (editor.pinned(), window.clone());
                spawn_dialog(async move {
                    let Some(file) = rfd::AsyncFileDialog::new()
                        .set_title("Import Equalizer APO / AutoEQ preset")
                        .add_filter("Equalizer APO preset", &["txt"])
                        .pick_file()
                        .await
                    else {
                        return;
                    };
                    let warnings = match std::fs::read_to_string(file.path()) {
                        Ok(text) => match apo::import(&text) {
                            Ok(import) => {
                                editor.edit::<ParametricSettings>(|s| *s = import.settings);
                                editor.refresh();
                                import
                                    .warnings
                                    .iter()
                                    .map(|w| format!("Line {}: {}", w.line, w.message))
                                    .collect()
                            }
                            Err(e) => vec![format!("Cannot import {}: {e}", file.file_name())],
                        },
                        Err(e) => vec![format!("Cannot read {}: {e}", file.file_name())],
                    };
                    show_warnings(&window, warnings);
                });
            }
        });
        ui.on_export_file({
            let window = window.as_weak();
            move || {
                let (editor, window) = (editor.pinned(), window.clone());
                spawn_dialog(async move {
                    let Some(file) = rfd::AsyncFileDialog::new()
                        .set_title("Export Equalizer APO preset")
                        .add_filter("Equalizer APO preset", &["txt"])
                        .set_file_name("ParametricEQ.txt")
                        .save_file()
                        .await
                    else {
                        return;
                    };
                    let text = apo::export(&editor.settings::<ParametricSettings>());
                    if let Err(e) = std::fs::write(file.path(), text) {
                        show_warnings(
                            &window,
                            vec![format!("Cannot write {}: {e}", file.file_name())],
                        );
                    }
                });
            }
        });
    }

    fn show(&self, window: &MainWindow, settings: &dyn PluginSettings) {
        if let Some(s) = settings.as_any().downcast_ref::<ParametricSettings>() {
            self.sync(window, s);
        }
    }

    fn edited(&self, window: &MainWindow, settings: &dyn PluginSettings) {
        self.show(window, settings);
    }
}

/// Runs a file dialog future on the UI event loop. rfd waits for the portal
/// or zenity on its own thread, so the UI stays responsive and the result is
/// applied on the UI thread.
fn spawn_dialog(dialog: impl std::future::Future<Output = ()> + 'static) {
    if let Err(e) = slint::spawn_local(dialog) {
        log::error!("cannot open a file dialog: {e}");
    }
}

fn show_warnings(window: &slint::Weak<MainWindow>, warnings: Vec<String>) {
    if let Some(window) = window.upgrade() {
        let warnings: Vec<SharedString> = warnings.into_iter().map(Into::into).collect();
        window
            .global::<ParametricEqUi>()
            .set_warnings(ModelRc::from(Rc::new(VecModel::from(warnings))));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounding_keeps_values_readable() {
        assert_eq!(round_significant(1234.567, 4), 1235.0);
        assert_eq!(round_significant(31.4159, 4), 31.42);
        assert_eq!(round_significant(0.61803, 3), 0.618);
        assert_eq!(clamp_freq(5.0), MIN_FREQ);
        assert_eq!(clamp_gain(30.0), MAX_GAIN);
        assert_eq!(format_value(0.618), "0.618");
    }

    #[test]
    fn kind_names_follow_filter_kinds() {
        assert_eq!(KIND_NAMES.len(), FilterKind::ALL.len());
        assert_eq!(kind_index(FilterKind::Notch), 5);
    }
}
