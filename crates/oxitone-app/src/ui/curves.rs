//! Response curves. Each plugin's response is evaluated analytically at one
//! frequency per pixel column and drawn with tiny-skia straight into the
//! pixel buffer Slint displays.

use oxitone_core::{PluginSettings, Registry, ResponseModel};
use oxitone_dsp::biquad::ResponsePoint;
use oxitone_dsp::response::cascade_db_into;
use slint::{Image, Rgba8Pixel, SharedPixelBuffer};
use tiny_skia::{FillRule, Paint, PathBuilder, PixmapMut, Rect, Stroke, Transform};

/// Axis limits, shared with the Slint `Curves` global.
pub const MIN_FREQ: f64 = 10.0;
pub const MAX_FREQ: f64 = 22_000.0;
pub const DB_RANGE: f64 = 24.0;

/// Logical x of `freq` in a view `width` wide.
pub fn x_for(freq: f64, width: f64) -> f64 {
    width * (freq / MIN_FREQ).ln() / (MAX_FREQ / MIN_FREQ).ln()
}

/// Logical y of `db` in a view `height` high.
pub fn y_for(db: f64, height: f64) -> f64 {
    height * (0.5 - db / (2.0 * DB_RANGE))
}

/// Frequency at the centre of each of `width` pixel columns.
fn column_frequency(column: usize, width: usize) -> f64 {
    MIN_FREQ * (MAX_FREQ / MIN_FREQ).powf((column as f64 + 0.5) / width as f64)
}

/// Draws a plugin curve over the combined chain curve.
#[derive(Debug, Default)]
pub struct CurveRenderer {
    width: u32,
    height: u32,
    /// Device pixels per logical pixel, for line widths.
    scale: f32,
}

const GRID: [u8; 4] = [255, 255, 255, 18];
const GRID_ZERO: [u8; 4] = [255, 255, 255, 46];
const COMBINED: [u8; 4] = [170, 178, 192, 150];
const CURVE: [u8; 4] = [79, 157, 255, 255];
const CURVE_FILL: [u8; 4] = [79, 157, 255, 40];

const GRID_FREQS: [f64; 28] = [
    20.0, 30.0, 40.0, 50.0, 60.0, 70.0, 80.0, 90.0, 100.0, 200.0, 300.0, 400.0, 500.0, 600.0,
    700.0, 800.0, 900.0, 1e3, 2e3, 3e3, 4e3, 5e3, 6e3, 7e3, 8e3, 9e3, 10e3, 20e3,
];

impl CurveRenderer {
    pub fn set_size(&mut self, width: u32, height: u32, scale: f32) {
        (self.width, self.height, self.scale) = (width, height, scale);
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    /// Renders `curve` (one dB value per column) over `combined`.
    pub fn render(&self, curve: &[f64], combined: &[f64]) -> SharedPixelBuffer<Rgba8Pixel> {
        let (w, h) = (self.width, self.height);
        let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(w, h);
        let Some(mut pixmap) = PixmapMut::from_bytes(buffer.make_mut_bytes(), w, h) else {
            return buffer;
        };
        let (wf, hf) = (f64::from(w), f64::from(h));

        // Hairlines need no anti-aliasing when snapped to whole pixels.
        let mut paint = Paint {
            anti_alias: false,
            ..Paint::default()
        };
        let line = self.scale.max(1.0).round();
        set_color(&mut paint, GRID);
        for f in GRID_FREQS {
            let x = x_for(f, wf).round() as f32;
            fill_rect(&mut pixmap, &paint, x, 0.0, line, h as f32);
        }
        for db in (-18..=18).step_by(6) {
            set_color(&mut paint, if db == 0 { GRID_ZERO } else { GRID });
            let y = y_for(f64::from(db), hf).round() as f32;
            fill_rect(&mut pixmap, &paint, 0.0, y, w as f32, line);
        }

        paint.anti_alias = true;
        let zero = y_for(0.0, hf) as f32;
        if let Some(path) = polyline(combined, hf) {
            set_color(&mut paint, COMBINED);
            let stroke = Stroke {
                width: 1.25 * self.scale,
                ..Stroke::default()
            };
            pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
        }
        if let Some(path) = polyline(curve, hf) {
            let mut area = PathBuilder::new();
            area.move_to(0.5, zero);
            for (i, &db) in curve.iter().enumerate() {
                area.line_to(i as f32 + 0.5, clamp_y(y_for(db, hf), hf));
            }
            area.line_to(curve.len() as f32 - 0.5, zero);
            area.close();
            // A flat curve encloses no area, which tiny-skia refuses to fill.
            if let Some(area) = area.finish().filter(|a| a.bounds().height() > 0.0) {
                set_color(&mut paint, CURVE_FILL);
                pixmap.fill_path(
                    &area,
                    &paint,
                    FillRule::Winding,
                    Transform::identity(),
                    None,
                );
            }
            set_color(&mut paint, CURVE);
            let stroke = Stroke {
                width: 2.0 * self.scale,
                ..Stroke::default()
            };
            pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
        }
        buffer
    }
}

fn set_color(paint: &mut Paint, [r, g, b, a]: [u8; 4]) {
    paint.set_color_rgba8(r, g, b, a);
}

fn fill_rect(pixmap: &mut PixmapMut, paint: &Paint, x: f32, y: f32, w: f32, h: f32) {
    if let Some(rect) = Rect::from_xywh(x, y, w, h) {
        pixmap.fill_rect(rect, paint, Transform::identity(), None);
    }
}

/// Keeps deep cuts (a high-pass far below its corner) a little outside the
/// view instead of producing huge coordinates.
fn clamp_y(y: f64, height: f64) -> f32 {
    y.clamp(-0.1 * height, 1.1 * height) as f32
}

fn polyline(db: &[f64], height: f64) -> Option<tiny_skia::Path> {
    let (first, rest) = db.split_first()?;
    let mut path = PathBuilder::with_capacity(db.len() + 1, db.len() + 1);
    path.move_to(0.5, clamp_y(y_for(*first, height), height));
    for (i, &value) in rest.iter().enumerate() {
        path.line_to(i as f32 + 1.5, clamp_y(y_for(value, height), height));
    }
    path.finish()
}

/// Per-plugin curves and the combined curve, kept up to date incrementally:
/// an edit re-evaluates only the edited plugin.
pub struct CurveSet {
    rate: f64,
    models: Vec<Option<Box<dyn ResponseModel>>>,
    points: Vec<ResponsePoint>,
    curves: Vec<Vec<f64>>,
    combined: Vec<f64>,
    renderer: CurveRenderer,
}

impl CurveSet {
    pub fn new(registry: &Registry, rate: f64) -> Self {
        let mut set = CurveSet {
            rate: 0.0,
            models: Vec::new(),
            points: Vec::new(),
            curves: Vec::new(),
            combined: Vec::new(),
            renderer: CurveRenderer::default(),
        };
        set.set_rate(registry, rate);
        set
    }

    pub fn rate(&self) -> f64 {
        self.rate
    }

    /// Rebuilds the response models for a new sample rate. Curves must be
    /// re-evaluated afterwards.
    pub fn set_rate(&mut self, registry: &Registry, rate: f64) {
        self.rate = rate;
        self.models = registry.iter().map(|p| p.response(rate)).collect();
        self.curves = vec![Vec::new(); self.models.len()];
        self.update_points();
    }

    /// Sets the view's size in device pixels; returns whether it changed.
    pub fn set_size(&mut self, width: u32, height: u32, scale: f32) -> bool {
        let changed = (width, height) != (self.renderer.width, self.renderer.height)
            || scale != self.renderer.scale;
        if changed {
            self.renderer.set_size(width, height, scale);
            self.update_points();
        }
        changed
    }

    fn update_points(&mut self) {
        let width = self.renderer.width() as usize;
        self.points = (0..width)
            .map(|c| ResponsePoint::new(column_frequency(c, width), self.rate))
            .collect();
    }

    /// Re-evaluates plugin `index` for `settings`.
    pub fn update(&mut self, index: usize, settings: &dyn PluginSettings) {
        let curve = &mut self.curves[index];
        curve.resize(self.points.len(), 0.0);
        match &self.models[index] {
            Some(model) => cascade_db_into(&model.stages(settings), &self.points, curve),
            None => curve.fill(0.0),
        }
    }

    /// Renders the curve of plugin `selected` over the combined response of
    /// the plugins that are not bypassed. Returns `None` while the view has
    /// no area.
    pub fn render(&mut self, selected: usize, bypassed: &[bool]) -> Option<Image> {
        let n = self.points.len();
        if n == 0 || self.renderer.height == 0 {
            return None;
        }
        self.combined.clear();
        self.combined.resize(n, 0.0);
        for (curve, _) in self.curves.iter().zip(bypassed).filter(|(_, b)| !**b) {
            for (c, v) in self.combined.iter_mut().zip(curve) {
                *c += v;
            }
        }
        let curve = self.curves.get(selected).map_or(&[][..], |c| c.as_slice());
        let buffer = self.renderer.render(curve, &self.combined);
        Some(Image::from_rgba8_premultiplied(buffer))
    }
}
