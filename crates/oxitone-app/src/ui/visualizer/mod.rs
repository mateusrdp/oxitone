//! The visualizer at the top of the window: the spectrum as segmented bars,
//! under the waveform of the last seconds.
//!
//! Slint asks for a frame while audio flows and the view is on screen. Each
//! frame reads what the pipeline has put into its `Scope` since the last one,
//! so there is no thread and no timer, and a hidden view costs nothing.

mod history;
mod painter;

use std::rc::Rc;
use std::sync::Arc;

use oxitone_core::ring::{Ring, load};
use oxitone_core::{PipelineKind, Scope};
use oxitone_dsp::spectrum::Spectrum;
use slint::{ComponentHandle, Image};

use super::{App, MainWindow, VisualizerUi};
use history::{Extent, History};
use painter::Painter;

const MIN_FREQ: f64 = 25.0;
const MAX_FREQ: f64 = 20_000.0;
/// Width of a bar with its gap, in logical pixels.
const BAR_PITCH: f32 = 13.0;
/// Bottom of the bars' scale in dB, and silence.
const FLOOR_DB: f32 = -66.0;
/// How fast bars and the peak fall, in dB per second. They rise at once.
const BAR_FALL: f32 = 45.0;
const PEAK_FALL: f32 = 24.0;
/// The picture may lag behind the audio by this much, in seconds.
const MAX_LAG: f64 = 0.25;
/// The longest block the audio thread appends at once.
const MAX_BLOCK: u64 = 8192;

/// Size of the picture in device pixels, and how many make a logical one.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Size {
    width: usize,
    height: usize,
    scale: f32,
}

/// What is drawn: the audio being followed and the levels on show.
#[derive(Default)]
pub(super) struct Visualizer {
    /// `None` until a frame finds a pipeline to follow.
    source: Option<Source>,
    levels: Levels,
    painter: Painter,
}

impl Visualizer {
    /// Forgets the audio seen so far.
    pub(super) fn clear(&mut self) {
        self.source = None;
    }

    /// The picture at `tick`, in seconds, or at rest while no audio flows:
    /// the bars are down and the waveform stands still.
    fn frame(&mut self, scope: &Scope, rate: f64, tick: Option<f64>, size: Size) -> Image {
        if let Some(ring) = scope.ring() {
            let is_followed = (self.source.as_ref())
                .is_some_and(|source| Arc::ptr_eq(&source.ring, &ring) && source.rate == rate);
            if !is_followed {
                self.source = Some(Source::new(ring, rate));
                self.levels = Levels::default();
            }
        }
        let bars = (size.width as f32 / (BAR_PITCH * size.scale)).round() as usize;
        self.levels.resize(bars.max(1));
        match (tick, &mut self.source) {
            (Some(tick), Some(source)) => {
                let (elapsed, peak) = source.advance(tick);
                self.levels.fall(elapsed);
                self.levels.rise(source, peak);
            }
            _ => self.levels.fall(f32::INFINITY),
        }
        let history = self.source.as_ref().map(|source| &source.history);
        self.painter.paint(size, &self.levels, history)
    }
}

/// The audio of one pipeline, and how far it has been shown.
struct Source {
    ring: Arc<Ring>,
    rate: f64,
    spectrum: Spectrum,
    history: History,
    /// Position in the ring, in frames. It moves with the clock of the screen,
    /// not with the blocks of the audio, whose steps would be visible.
    shown: f64,
    last_tick: Option<f64>,
}

impl Source {
    fn new(ring: Arc<Ring>, rate: f64) -> Self {
        Source {
            spectrum: Spectrum::new(rate),
            history: History::new(rate),
            shown: ring.end() as f64,
            last_tick: None,
            ring,
            rate,
        }
    }

    /// Moves on to `tick` and takes the audio on the way into the history.
    /// Returns the time since the last frame and the peak in it.
    fn advance(&mut self, tick: f64) -> (f32, f32) {
        let elapsed = self.last_tick.map_or(0.0, |last| (tick - last).max(0.0));
        self.last_tick = Some(tick);
        let end = self.ring.end();
        let from = self.shown as u64;
        self.shown = (self.shown + elapsed * self.rate).min(end as f64);
        if end as f64 - self.shown > MAX_LAG * self.rate {
            self.shown = end as f64;
        }
        let to = self.shown as u64;
        // After a pause of the window, such as when it was minimised, the
        // audio in between is gone.
        let kept = from.max((end + MAX_BLOCK).saturating_sub(self.ring.capacity()));
        let first = kept.min(to);
        self.history.skip(first - from);
        let mut heard = Extent::default();
        for position in first..to {
            let mut extent = Extent::default();
            for sample in self.ring.frame(position) {
                extent.include(load(sample));
            }
            self.history.push(extent);
            heard.merge(extent);
        }
        (elapsed as f32, heard.peak())
    }
}

/// The levels on show, in dB.
struct Levels {
    /// One per bar, from [`FLOOR_DB`] up.
    bars: Vec<f32>,
    /// The highest sample of any channel. Above 0 it clips.
    peak: f32,
    powers: Vec<f32>,
}

impl Default for Levels {
    fn default() -> Self {
        Levels {
            bars: Vec::new(),
            peak: FLOOR_DB,
            powers: Vec::new(),
        }
    }
}

impl Levels {
    fn resize(&mut self, bars: usize) {
        self.bars.resize(bars, FLOOR_DB);
    }

    fn fall(&mut self, elapsed: f32) {
        for level in &mut self.bars {
            *level = (*level - BAR_FALL * elapsed).max(FLOOR_DB);
        }
        self.peak = (self.peak - PEAK_FALL * elapsed).max(FLOOR_DB);
    }

    /// Raises the levels to `peak` and to the spectrum of the audio shown last.
    /// Of several channels, the loudest counts, as each clips on its own.
    fn rise(&mut self, source: &mut Source, peak: f32) {
        self.peak = self.peak.max(20.0 * peak.log10());
        if !source.spectrum.has_bands(self.bars.len()) {
            (source.spectrum).set_bands(MIN_FREQ, MAX_FREQ, self.bars.len());
        }
        self.powers.clear();
        self.powers.resize(self.bars.len(), 0.0);
        let frames = source.spectrum.frames() as u64;
        // Before the first frame, this reaches the ring's silence.
        let first = (source.shown as u64).wrapping_sub(frames);
        let ring = &source.ring;
        for channel in 0..ring.frame(0).len() {
            let sample = |i: usize| load(&ring.frame(first.wrapping_add(i as u64))[channel]);
            source.spectrum.raise(sample, &mut self.powers);
        }
        for (level, power) in self.bars.iter_mut().zip(&self.powers) {
            *level = level.max(10.0 * power.log10());
        }
    }
}

impl App {
    pub(super) fn bind_visualizer(self: &Rc<Self>, window: &MainWindow) {
        let view = window.global::<VisualizerUi>();
        view.set_min_freq(MIN_FREQ as f32);
        view.set_max_freq(MAX_FREQ as f32);
        let app = Rc::downgrade(self);
        view.on_frame(move |streaming, tick, width, height| {
            let tick = streaming.then_some(tick as f64 / 1000.0);
            app.upgrade().map_or_else(Image::default, |app| {
                app.visualizer_frame(tick, width as usize, height as usize)
            })
        });
        view.on_set_shown(self.handler1(App::show_visualizer));
        view.on_set_height(self.handler1(App::set_visualizer_height));
        let state = self.model.borrow().state.visualizer;
        view.set_shown(state.shown);
        view.set_height(state.height);
    }

    fn visualizer_frame(&self, tick: Option<f64>, width: usize, height: usize) -> Image {
        let Some(window) = self.window.upgrade() else {
            return Image::default();
        };
        let size = Size {
            width,
            height,
            scale: window.window().scale_factor(),
        };
        let Ok(model) = self.model.try_borrow() else {
            return Image::default();
        };
        let (scope, rate) = (&self.scopes[model.tab.index()], model.current().rate);
        self.visualizer.borrow_mut().frame(scope, rate, tick, size)
    }

    fn show_visualizer(&self, shown: bool) {
        self.model.borrow_mut().state.visualizer.shown = shown;
        self.save_state();
        self.watch_scopes(self.is_window_shown());
    }

    fn set_visualizer_height(&self, height: f32) {
        self.model.borrow_mut().state.visualizer.height = height;
        self.save_state();
    }

    /// Has the audio thread copy audio only for the pipeline on show, and only
    /// while the visualizer can be seen.
    pub(super) fn watch_scopes(&self, is_window_visible: bool) {
        let model = self.model.borrow();
        let is_visible = is_window_visible && model.state.visualizer.shown;
        for kind in PipelineKind::ALL {
            self.scopes[kind.index()].watch(is_visible && kind == model.tab);
        }
        // The waveform would join what came before a gap to what comes after.
        self.visualizer.borrow_mut().clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: f64 = 48_000.0;
    const SIZE: Size = Size {
        width: 1180,
        height: 116,
        scale: 1.0,
    };

    /// Shows `seconds` of a 1 kHz tone at 60 frames per second, which arrives
    /// in blocks of 1024.
    fn play(visualizer: &mut Visualizer, scope: &Arc<Scope>, amplitude: f32, seconds: f64) {
        scope.watch(true);
        let writer = scope.writer(2);
        let mut written = 0;
        for frame in 0..(seconds * 60.0) as usize {
            let tick = frame as f64 / 60.0;
            while (written as f64) < tick * RATE {
                let mut tone = [0.0; 1024];
                for (i, sample) in tone.iter_mut().enumerate() {
                    let phase = std::f32::consts::TAU * ((written + i) % 48) as f32 / 48.0;
                    *sample = amplitude * phase.sin();
                }
                writer.write(&[&mut tone, &mut [0.0; 1024]]);
                written += 1024;
            }
            visualizer.frame(scope, RATE, Some(tick), SIZE);
        }
    }

    #[test]
    fn a_tone_raises_its_bar_and_the_peak() {
        let (mut visualizer, scope) = (Visualizer::default(), Arc::default());
        play(&mut visualizer, &scope, 0.5, 1.0);
        let bars = &visualizer.levels.bars;
        let loudest = (0..bars.len()).max_by(|&a, &b| bars[a].total_cmp(&bars[b]));
        let expected = (1000.0 / MIN_FREQ).ln() / (MAX_FREQ / MIN_FREQ).ln() * bars.len() as f64;
        assert_eq!(loudest, Some(expected as usize));
        assert!((visualizer.levels.peak - -6.02).abs() < 0.5);
        assert_eq!(bars[0], FLOOR_DB);
    }

    #[test]
    fn the_picture_keeps_up_with_the_audio() {
        let (mut visualizer, scope) = (Visualizer::default(), Arc::default());
        play(&mut visualizer, &scope, 0.5, 5.0);
        let source = visualizer.source.as_ref().unwrap();
        let lag = source.ring.end() as f64 - source.shown;
        assert!((0.0..=2048.0).contains(&lag), "{lag} frames behind");
    }

    #[test]
    fn at_rest_the_bars_are_down() {
        let (mut visualizer, scope) = (Visualizer::default(), Arc::default());
        play(&mut visualizer, &scope, 0.5, 1.0);
        visualizer.frame(&scope, RATE, None, SIZE);
        assert!(visualizer.levels.bars.iter().all(|&bar| bar == FLOOR_DB));
        assert!(visualizer.source.is_some(), "the waveform stays");
    }

    #[test]
    fn a_window_that_was_minimised_goes_on_with_the_present() {
        let (mut visualizer, scope) = (Visualizer::default(), Arc::<Scope>::default());
        scope.watch(true);
        let writer = scope.writer(1);
        visualizer.frame(&scope, RATE, Some(0.0), SIZE);
        for _ in 0..100 {
            writer.write(&[&mut [0.25; 8192]]);
        }
        visualizer.frame(&scope, RATE, Some(1.0), SIZE);
        let source = visualizer.source.as_ref().unwrap();
        assert_eq!(source.shown, 819_200.0);
        assert!((visualizer.levels.peak - -12.04).abs() < 0.01);
    }

    /// `cargo test --release -p oxitone-app visualizer -- --nocapture`
    #[test]
    #[cfg_attr(
        debug_assertions,
        ignore = "timing is only meaningful in release builds"
    )]
    fn time_per_frame() {
        for (name, scale) in [("1180 × 116", 1.0), ("2360 × 232", 2.0)] {
            let size = Size {
                width: (1180.0 * scale) as usize,
                height: (116.0 * scale) as usize,
                scale,
            };
            let (mut visualizer, scope) = (Visualizer::default(), Arc::default());
            play(&mut visualizer, &scope, 0.9, 9.0);
            let start = std::time::Instant::now();
            for frame in 0..1000 {
                visualizer.frame(&scope, RATE, Some(9.0 + f64::from(frame) / 60.0), size);
            }
            println!("{name}: {:.0} µs", start.elapsed().as_secs_f64() * 1e3);
        }
    }
}
