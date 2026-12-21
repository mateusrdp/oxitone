//! Curve redraw cost at 1080p width, and tiny-skia into an image against a
//! Slint `Path`, both measured through Slint's software renderer so the
//! cost of getting the pixels on screen is included.
//!
//! `cargo test --release -p oxitone-app curve_redraw -- --ignored --nocapture`

use std::fmt::Write;
use std::rc::Rc;
use std::time::{Duration, Instant};

use oxitone_core::Registry;
use oxitone_dsp::{FilterKind, GraphicSettings, ParametricBand, ParametricSettings};
use slint::platform::software_renderer::{
    MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType,
};
use slint::platform::{Platform, WindowAdapter};
use slint::{ComponentHandle, Image, SharedString};

use super::{CurveSet, simplify, to_points, y_for};

const WIDTH: u32 = 1920;
const HEIGHT: u32 = 400;
const ITERATIONS: u32 = 300;

slint::slint! {
    #[edition = "1.19"]
    export component Bench inherits Window {
        in property <image> curve;
        in property <bool> use-path;
        in property <string> combined;
        in property <string> line;
        in property <string> area;
        width: 1920px;
        height: 400px;
        background: #16181d;
        if !use-path: Image {
            width: 1920px;
            height: 400px;
            source: root.curve;
        }
        if use-path: Path {
            width: 1920px;
            height: 400px;
            viewbox-width: 1920;
            viewbox-height: 400;
            commands: root.area;
            fill: #4f9dff28;
        }
        if use-path: Path {
            width: 1920px;
            height: 400px;
            viewbox-width: 1920;
            viewbox-height: 400;
            commands: root.combined;
            stroke: #aab2c096;
            stroke-width: 1px;
        }
        if use-path: Path {
            width: 1920px;
            height: 400px;
            viewbox-width: 1920;
            viewbox-height: 400;
            commands: root.line;
            stroke: #4f9dff;
            stroke-width: 2px;
        }
    }
}

struct BenchPlatform(Rc<MinimalSoftwareWindow>);

impl Platform for BenchPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(self.0.clone())
    }
}

fn settings(step: usize) -> (GraphicSettings, ParametricSettings) {
    let mut graphic = GraphicSettings::default();
    for (i, g) in graphic.gains_db.iter_mut().enumerate() {
        *g = ((i * 7 + step) % 25) as f64 - 12.0;
    }
    let bands = (0..10)
        .map(|i| {
            let freq = 40.0 * 1.8f64.powi(i) * (1.0 + 0.001 * step as f64);
            ParametricBand::new(FilterKind::Bell, freq, 6.0 - i as f64, 1.4)
        })
        .collect();
    let parametric = ParametricSettings {
        bands,
        preamp_db: -3.0,
    };
    (graphic, parametric)
}

/// SVG path commands for the same simplified polyline the image variant
/// strokes, closed down to 0 dB for the fill.
fn path_commands(db: &[f64], height: f64, close: bool) -> SharedString {
    let points = simplify(&to_points(db, height));
    let mut s = String::with_capacity(points.len() * 16);
    let zero = y_for(0.0, height);
    for (i, &(x, y)) in points.iter().enumerate() {
        let cmd = match (i, close) {
            (0, false) => 'M',
            (0, true) => {
                let _ = write!(s, "M {x:.1} {zero:.2} ");
                'L'
            }
            _ => 'L',
        };
        let _ = write!(s, "{cmd} {x:.1} {y:.2} ");
    }
    if let (true, Some(&(x, _))) = (close, points.last()) {
        let _ = write!(s, "L {x:.1} {zero:.2} Z");
    }
    s.into()
}

fn mean(total: Duration) -> f64 {
    total.as_secs_f64() * 1e6 / f64::from(ITERATIONS)
}

#[test]
#[ignore = "timing measurement"]
fn curve_redraw() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(BenchPlatform(window.clone()))).unwrap();
    let ui = Bench::new().unwrap();
    window.set_size(slint::PhysicalSize::new(WIDTH, HEIGHT));
    ui.show().unwrap();
    let mut buffer = vec![PremultipliedRgbaColor::default(); (WIDTH * HEIGHT) as usize];

    let registry = Registry::builtin();
    let mut curves = CurveSet::new(&registry, 48_000.0);
    curves.set_size(WIDTH, HEIGHT, 1.0);
    let (graphic, parametric) = settings(0);
    curves.update(0, &graphic);
    curves.update(1, &parametric);
    let bypassed = [false, false];

    let (mut evaluate, mut draw, mut composite_image) = Default::default();
    let (mut build_path, mut composite_path) = (Duration::ZERO, Duration::ZERO);
    let (mut graphic_edit, mut lit_image, mut lit_path) = (Duration::ZERO, 0usize, 0usize);
    for step in 1..=ITERATIONS as usize {
        let (graphic, parametric) = settings(step);

        // An edit of the parametric EQ: evaluate it, then draw.
        let t = Instant::now();
        curves.update(1, &parametric);
        evaluate += t.elapsed();
        let t = Instant::now();
        let image: Image = curves.render(Some(1), &bypassed).unwrap();
        draw += t.elapsed();
        ui.set_use_path(false);
        ui.set_curve(image);
        let t = Instant::now();
        window.draw_if_needed(|r| {
            r.render(&mut buffer, WIDTH as usize);
        });
        composite_image += t.elapsed();
        lit_image = buffer
            .iter()
            .filter(|p| p.alpha > 0 && p.blue > 120)
            .count();

        // The same curves as Slint paths.
        let t = Instant::now();
        let height = f64::from(HEIGHT);
        ui.set_combined(path_commands(&curves.combined, height, false));
        ui.set_line(path_commands(&curves.curves[1], height, false));
        ui.set_area(path_commands(&curves.curves[1], height, true));
        build_path += t.elapsed();
        ui.set_use_path(true);
        let t = Instant::now();
        window.draw_if_needed(|r| {
            r.render(&mut buffer, WIDTH as usize);
        });
        composite_path += t.elapsed();
        lit_path = buffer
            .iter()
            .filter(|p| p.alpha > 0 && p.blue > 120)
            .count();

        // A graphic EQ edit includes the band-interaction solve.
        let t = Instant::now();
        curves.update(0, &graphic);
        graphic_edit += t.elapsed();
    }

    let image_total = mean(evaluate + draw + composite_image);
    let path_total = mean(evaluate + build_path + composite_path);
    println!("1920 × 400 px, mean of {ITERATIONS} redraws");
    println!(
        "  evaluate parametric curve (10 bands): {:7.1} µs",
        mean(evaluate)
    );
    println!(
        "  evaluate graphic curve (solve + 32 bands): {:7.1} µs",
        mean(graphic_edit)
    );
    println!(
        "  tiny-skia draw into the image:        {:7.1} µs",
        mean(draw)
    );
    println!(
        "  software renderer, image frame:       {:7.1} µs",
        mean(composite_image)
    );
    println!(
        "  build path commands:                  {:7.1} µs",
        mean(build_path)
    );
    println!(
        "  software renderer, path frame:        {:7.1} µs",
        mean(composite_path)
    );
    println!("  total, tiny-skia image:               {image_total:7.1} µs");
    println!("  total, Slint Path:                    {path_total:7.1} µs");
    println!("  lit pixels: image {lit_image}, path {lit_path}");
    assert!(
        lit_image > 0 && lit_path > 0,
        "both variants must draw the curve"
    );
}
