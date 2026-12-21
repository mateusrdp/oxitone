//! Response curves. Each plugin's response is evaluated analytically at one
//! frequency per pixel column and drawn with tiny-skia straight into the
//! pixel buffer Slint displays.

use oxitone_core::{PluginSettings, Registry, ResponseModel};
use oxitone_dsp::biquad::ResponsePoint;
use oxitone_dsp::response::cascade_db_into;
use slint::{Image, Rgba8Pixel, SharedPixelBuffer};
use tiny_skia::{FillRule, Paint, PathBuilder, PixmapMut, Stroke, Transform};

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

/// Draws a plugin curve over the combined chain curve onto a transparent
/// image; the grid and labels are static Slint items underneath.
#[derive(Default)]
pub struct CurveRenderer {
    width: u32,
    height: u32,
    /// Device pixels per logical pixel, for line widths.
    scale: f32,
    /// Two buffers used in turn, each with the rows its last frame drew
    /// into. Allocating and zeroing a fresh 1920 × 400 buffer per frame
    /// cost 0.75 ms; the buffer not on screen can be reused once Slint has
    /// let go of it, and only its dirty rows need clearing.
    buffers: [Option<(SharedPixelBuffer<Rgba8Pixel>, Rows)>; 2],
    next: usize,
}

/// Half-open range of pixel rows.
type Rows = (u32, u32);

const COMBINED: [u8; 4] = [170, 178, 192, 150];
const CURVE: [u8; 4] = [79, 157, 255, 255];
const CURVE_FILL: [u8; 4] = [79, 157, 255, 40];

impl CurveRenderer {
    pub fn set_size(&mut self, width: u32, height: u32, scale: f32) {
        (self.width, self.height, self.scale) = (width, height, scale);
        self.buffers = Default::default();
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    /// Renders `curve` (one dB value per column) over `combined`.
    pub fn render(&mut self, curve: &[f64], combined: &[f64]) -> SharedPixelBuffer<Rgba8Pixel> {
        let (w, h) = (self.width, self.height);
        let index = self.next;
        self.next ^= 1;
        let (mut buffer, (top, bottom)) = self.buffers[index]
            .take()
            .unwrap_or_else(|| (SharedPixelBuffer::new(w, h), (0, 0)));
        // Copies only if Slint still holds this buffer.
        let bytes = buffer.make_mut_bytes();
        bytes[(top * w * 4) as usize..(bottom * w * 4) as usize].fill(0);
        let Some(mut pixmap) = PixmapMut::from_bytes(bytes, w, h) else {
            return buffer;
        };

        let hf = f64::from(h);
        let zero = y_for(0.0, hf) as f32;
        let combined = simplify(&to_points(combined, hf));
        let curve = simplify(&to_points(curve, hf));
        let mut paint = Paint::default();
        let mut rows = Bounds::new(zero);
        if let Some(path) = polyline(&combined) {
            // One device pixel keeps tiny-skia on its hairline path, which
            // measured 4× faster than a 1.25 px stroke.
            let width = 1.0;
            rows.include(&path, width);
            set_color(&mut paint, COMBINED);
            let stroke = Stroke {
                width,
                ..Stroke::default()
            };
            pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
        }
        if let (Some(path), Some(first), Some(last)) =
            (polyline(&curve), curve.first(), curve.last())
        {
            let mut area = PathBuilder::new();
            area.move_to(first.0, zero);
            for &(x, y) in &curve {
                area.line_to(x, y);
            }
            area.line_to(last.0, zero);
            area.close();
            // A flat curve encloses no area, which tiny-skia refuses to fill.
            // The fill's curved edge lies under the stroke, so it needs no
            // anti-aliasing, which makes the fill a third cheaper.
            if let Some(area) = area.finish().filter(|a| a.bounds().height() > 0.0) {
                paint.anti_alias = false;
                set_color(&mut paint, CURVE_FILL);
                pixmap.fill_path(
                    &area,
                    &paint,
                    FillRule::Winding,
                    Transform::identity(),
                    None,
                );
                paint.anti_alias = true;
            }
            let width = 2.0 * self.scale;
            rows.include(&path, width);
            set_color(&mut paint, CURVE);
            let stroke = Stroke {
                width,
                ..Stroke::default()
            };
            pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
        }
        self.buffers[index] = Some((buffer.clone(), rows.rows(h)));
        buffer
    }
}

/// Vertical extent of everything drawn in a frame.
struct Bounds {
    top: f32,
    bottom: f32,
}

impl Bounds {
    fn new(y: f32) -> Self {
        Bounds { top: y, bottom: y }
    }

    fn include(&mut self, path: &tiny_skia::Path, stroke_width: f32) {
        let b = path.bounds();
        self.top = self.top.min(b.top() - stroke_width);
        self.bottom = self.bottom.max(b.bottom() + stroke_width);
    }

    fn rows(&self, height: u32) -> Rows {
        let top = self.top.floor().max(0.0) as u32;
        let bottom = (self.bottom.ceil() + 1.0).max(0.0) as u32;
        (top.min(height), bottom.min(height))
    }
}

fn set_color(paint: &mut Paint, [r, g, b, a]: [u8; 4]) {
    paint.set_color_rgba8(r, g, b, a);
}

/// Keeps deep cuts (a high-pass far below its corner) a little outside the
/// view instead of producing huge coordinates.
fn clamp_y(y: f64, height: f64) -> f32 {
    y.clamp(-0.1 * height, 1.1 * height) as f32
}

/// One point per pixel column, at the column centre.
fn to_points(db: &[f64], height: f64) -> Vec<(f32, f32)> {
    db.iter()
        .enumerate()
        .map(|(i, &v)| (i as f32 + 0.5, clamp_y(y_for(v, height), height)))
        .collect()
}

/// Largest distance, in device pixels, a simplified curve may deviate from
/// the evaluated one.
const TOLERANCE: f32 = 0.25;

/// Ramer–Douglas–Peucker simplification. Curves are evaluated once per
/// pixel column, but most of their length is smooth: stroking every column
/// cost several milliseconds at 1920 px, while sharp features such as a
/// narrow notch keep all the points they need.
fn simplify(points: &[(f32, f32)]) -> Vec<(f32, f32)> {
    if points.len() < 3 {
        return points.to_vec();
    }
    let mut keep = vec![false; points.len()];
    keep[0] = true;
    keep[points.len() - 1] = true;
    let mut stack = vec![(0, points.len() - 1)];
    while let Some((a, b)) = stack.pop() {
        let ((ax, ay), (bx, by)) = (points[a], points[b]);
        let (dx, dy) = (bx - ax, by - ay);
        let length = (dx * dx + dy * dy).sqrt();
        let (mut worst, mut index) = (0.0, a);
        for (i, &(px, py)) in points.iter().enumerate().take(b).skip(a + 1) {
            let distance = ((px - ax) * dy - (py - ay) * dx).abs() / length;
            if distance > worst {
                (worst, index) = (distance, i);
            }
        }
        if worst > TOLERANCE {
            keep[index] = true;
            stack.push((a, index));
            stack.push((index, b));
        }
    }
    points
        .iter()
        .zip(keep)
        .filter_map(|(&p, k)| k.then_some(p))
        .collect()
}

fn polyline(points: &[(f32, f32)]) -> Option<tiny_skia::Path> {
    let (&(x, y), rest) = points.split_first()?;
    let mut path = PathBuilder::with_capacity(points.len(), points.len());
    path.move_to(x, y);
    for &(x, y) in rest {
        path.line_to(x, y);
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

    /// Renders the combined response of the plugins that are not bypassed,
    /// under the curve of plugin `selected`, if any. Returns `None` while the view has
    /// no area.
    pub fn render(&mut self, selected: Option<usize>, bypassed: &[bool]) -> Option<Image> {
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
        let curve = selected
            .and_then(|i| self.curves.get(i))
            .map_or(&[][..], |c| c.as_slice());
        let buffer = self.renderer.render(curve, &self.combined);
        Some(Image::from_rgba8_premultiplied(buffer))
    }
}

#[cfg(test)]
mod bench;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simplification_stays_within_tolerance() {
        let points: Vec<(f32, f32)> = (0..1920)
            .map(|i| {
                let x = i as f32 + 0.5;
                // A smooth bump plus a one-pixel-wide notch.
                let notch = if i == 1200 { 80.0 } else { 0.0 };
                (x, 200.0 + 50.0 * (x / 300.0).sin() + notch)
            })
            .collect();
        let simple = simplify(&points);
        assert!(
            simple.len() < points.len() / 4,
            "{} points kept",
            simple.len()
        );
        assert!(simple.contains(&points[1200]), "sharp features are kept");
        // Every original point lies within tolerance of its segment.
        for &(px, py) in &points {
            let segment = simple
                .windows(2)
                .find(|w| w[0].0 <= px && px <= w[1].0)
                .unwrap();
            let ((ax, ay), (bx, by)) = (segment[0], segment[1]);
            let (dx, dy) = (bx - ax, by - ay);
            let distance = ((px - ax) * dy - (py - ay) * dx).abs() / (dx * dx + dy * dy).sqrt();
            assert!(distance <= TOLERANCE + 1e-3, "at x = {px}");
        }
    }
}
