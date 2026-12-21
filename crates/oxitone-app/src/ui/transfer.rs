//! Static transfer curve (output level against input level) of a dynamics
//! plugin, drawn with tiny-skia. It is redrawn only when the plugin's curve
//! is edited; the live operating point is a Slint item driven by the meters,
//! so a running stream never re-renders this image.

use oxitone_dsp::dynamics::Curve;
use slint::{Image, Rgba8Pixel, SharedPixelBuffer};
use tiny_skia::{Paint, PathBuilder, PixmapMut, Stroke, Transform};

/// Levels from `-SPAN_DB` to 0 dB on both axes, shared with the Slint view.
pub const SPAN_DB: f32 = 60.0;

/// Edge of the square view in logical pixels.
pub const SIZE: f32 = 240.0;

const CURVE: [u8; 4] = [79, 157, 255, 255];

/// Output level in dB for `input_db`: the curve's reduction and the make-up.
fn output_db(curve: &Curve, makeup_db: f32, input_db: f32) -> f32 {
    input_db + curve.gain_db(input_db) + makeup_db
}

/// Renders `curve` with `makeup_db` added into a square image of
/// `SIZE × scale` device pixels.
pub fn render(curve: &Curve, makeup_db: f32, scale: f32) -> Image {
    let side = (SIZE * scale).round().max(1.0) as u32;
    let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(side, side);
    if let Some(mut pixmap) = PixmapMut::from_bytes(buffer.make_mut_bytes(), side, side) {
        let extent = side as f32;
        let mut path = PathBuilder::with_capacity(side as usize, side as usize);
        for column in 0..side {
            let input = -SPAN_DB + SPAN_DB * (column as f32 + 0.5) / extent;
            let output = output_db(curve, makeup_db, input).max(-SPAN_DB);
            let x = column as f32 + 0.5;
            let y = extent * (-output / SPAN_DB);
            if column == 0 {
                path.move_to(x, y);
            } else {
                path.line_to(x, y);
            }
        }
        if let Some(path) = path.finish() {
            let mut paint = Paint::default();
            paint.set_color_rgba8(CURVE[0], CURVE[1], CURVE[2], CURVE[3]);
            let stroke = Stroke {
                width: 2.0 * scale,
                ..Stroke::default()
            };
            pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
        }
    }
    Image::from_rgba8_premultiplied(buffer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxitone_dsp::dynamics::CurveKind;

    const CURVE: Curve = Curve {
        kind: CurveKind::Compress,
        threshold_db: -30.0,
        ratio: 4.0,
        knee_db: 0.0,
        range_db: 60.0,
    };

    #[test]
    fn output_follows_the_ratio_above_the_threshold() {
        assert_eq!(output_db(&CURVE, 0.0, -40.0), -40.0);
        assert!((output_db(&CURVE, 0.0, 0.0) - -22.5).abs() < 1e-4);
        assert_eq!(output_db(&CURVE, 6.0, -40.0), -34.0);
    }

    #[test]
    fn the_image_is_square_at_device_resolution() {
        let image = render(&CURVE, 0.0, 1.5);
        assert_eq!(image.size().width, 360);
        assert_eq!(image.size().height, 360);
    }
}
