//! Draws the visualizer into the pixel buffer that Slint displays.
//!
//! Every row of pixels belongs to a segment of the bars, to the gap above it or
//! to a clipping line, and all rows of one kind look the same. Each kind is
//! painted once, with and without the waveform on top, and its rows only choose
//! between the two for each pixel.

use slint::{Image, Rgba8Pixel, SharedPixelBuffer};

use super::history::{Extent, History};
use super::{FLOOR_DB, Levels, Size};

const BACKGROUND: [f32; 3] = [22.0, 24.0, 29.0];
const WAVE: [f32; 3] = [240.0, 244.0, 250.0];
const WAVE_OPACITY: f32 = 0.6;
const CLIP_LINE: [f32; 3] = [255.0, 90.0, 95.0];
const CLIP_LINE_OPACITY: f32 = 0.35;
const BAR_OPACITY: f32 = 0.7;

/// Colours of the bars by how close the signal is to clipping, in dB.
const RAMP: [(f32, [f32; 3]); 4] = [
    (-18.0, [52.0, 199.0, 108.0]),
    (-8.0, [242.0, 201.0, 60.0]),
    (-3.0, [255.0, 138.0, 52.0]),
    (-0.5, [255.0, 66.0, 74.0]),
];

/// Part of the height above 0 dBFS, where clipped samples show.
const HEADROOM: f32 = 0.07;
/// Logical pixels.
const SEGMENT: f32 = 3.0;
const GAP: f32 = 2.0;

#[derive(Debug, Clone, Copy, PartialEq)]
enum Row {
    /// Counted from the bottom.
    Segment(usize),
    Gap,
    ClipLine,
}

#[derive(Default)]
pub struct Painter {
    /// Used in turn: Slint still holds the last one while the next is painted.
    buffers: [Option<SharedPixelBuffer<Rgba8Pixel>>; 2],
    next: usize,
    /// A row without and with the waveform.
    plain: Vec<Rgba8Pixel>,
    covered: Vec<Rgba8Pixel>,
    /// First row of the waveform in each column, and the one after its last.
    wave: Vec<(u32, u32)>,
}

impl Painter {
    pub fn paint(&mut self, size: Size, levels: &Levels, history: Option<&History>) -> Image {
        let (width, height) = (size.width, size.height);
        if width == 0 || height == 0 {
            return Image::default();
        }
        let buffer = self.buffers[self.next].take();
        let mut buffer = buffer
            .filter(|b| (b.width() as usize, b.height() as usize) == (width, height))
            .unwrap_or_else(|| SharedPixelBuffer::new(width as u32, height as u32));

        // 0 dBFS lies at the same height for the bars and the waveform.
        let top = (height as f32 * HEADROOM).round();
        let pixel = size.scale.round().max(1.0) as usize;
        self.wave.clear();
        match history {
            Some(history) => (self.wave)
                .extend((history.columns(width)).map(|e| wave_rows(e, top, height, pixel))),
            None => self.wave.resize(width, (0, 0)),
        }

        let segment = (SEGMENT * size.scale).round().max(1.0) as usize;
        let pitch = segment + (GAP * size.scale).round().max(1.0) as usize;
        let clip_lines = [top as usize, height - 1 - top as usize];
        let row_at = |y: usize| {
            let from_bottom = height - 1 - y;
            if clip_lines
                .iter()
                .any(|&line| y.abs_diff(line) < pixel.div_ceil(2))
            {
                Row::ClipLine
            } else if from_bottom % pitch < segment {
                Row::Segment(from_bottom / pitch)
            } else {
                Row::Gap
            }
        };
        // Level in dB in the middle of a segment.
        let level_of = |index: usize| {
            let from_bottom = (index * pitch) as f32 + segment as f32 / 2.0;
            FLOOR_DB * (1.0 - from_bottom / (height as f32 - top))
        };

        let mut painted = None;
        let rows = buffer.make_mut_slice().chunks_exact_mut(width);
        for (y, row) in rows.enumerate() {
            let kind = row_at(y);
            if painted != Some(kind) {
                self.paint_row(kind, level_of, levels, size);
                painted = Some(kind);
            }
            let y = y as u32;
            let pixels = self.plain.iter().zip(&self.covered).zip(&self.wave);
            for (pixel, ((plain, covered), &(first, end))) in row.iter_mut().zip(pixels) {
                *pixel = if (first <= y) & (y < end) {
                    *covered
                } else {
                    *plain
                };
            }
        }
        self.buffers[self.next] = Some(buffer.clone());
        self.next ^= 1;
        Image::from_rgba8(buffer)
    }

    fn paint_row(
        &mut self,
        row: Row,
        level_of: impl Fn(usize) -> f32,
        levels: &Levels,
        size: Size,
    ) {
        let ground = match row {
            Row::ClipLine => mix(BACKGROUND, CLIP_LINE, CLIP_LINE_OPACITY),
            _ => BACKGROUND,
        };
        self.plain.clear();
        self.plain.resize(size.width, pixel(ground));
        self.covered.clear();
        self.covered
            .resize(size.width, pixel(mix(ground, WAVE, WAVE_OPACITY)));
        let Row::Segment(index) = row else {
            return;
        };
        let level = level_of(index);
        // A single band stays far below 0 dB even while their sum clips, so
        // the tallest bar gets the colour of the signal's peak.
        let tallest = levels.bars.iter().copied().fold(FLOOR_DB, f32::max);
        let color = mix(BACKGROUND, ramp(level + levels.peak - tallest), BAR_OPACITY);
        let (plain, covered) = (pixel(color), pixel(mix(color, WAVE, WAVE_OPACITY)));
        let edge = |bar: usize| (bar * size.width) as f32 / levels.bars.len() as f32;
        let gap = (GAP * size.scale).round() as usize;
        for (bar, _) in (levels.bars.iter().enumerate()).filter(|&(_, &bar)| bar > level) {
            let first = edge(bar).round() as usize;
            let end = (edge(bar + 1).round() as usize).saturating_sub(gap);
            if first < end {
                self.plain[first..end].fill(plain);
                self.covered[first..end].fill(covered);
            }
        }
    }
}

/// The rows a column of the waveform covers: at least `thickness`, so that
/// silence is a line, or none where nothing is known.
fn wave_rows(extent: Extent, top: f32, height: usize, thickness: usize) -> (u32, u32) {
    if extent.is_empty() {
        return (0, 0);
    }
    let centre = height as f32 / 2.0;
    let row = |sample: f32| (centre - sample * (centre - top)).clamp(0.0, height as f32);
    let (first, end) = (row(extent.high).round(), row(extent.low).round());
    (first as u32, end.max(first + thickness as f32) as u32)
}

fn ramp(db: f32) -> [f32; 3] {
    let above = RAMP.iter().position(|&(level, _)| db < level);
    match above {
        Some(0) => RAMP[0].1,
        None => RAMP[RAMP.len() - 1].1,
        Some(i) => {
            let ((low, from), (high, to)) = (RAMP[i - 1], RAMP[i]);
            mix(from, to, (db - low) / (high - low))
        }
    }
}

fn mix(from: [f32; 3], to: [f32; 3], amount: f32) -> [f32; 3] {
    std::array::from_fn(|i| from[i] + (to[i] - from[i]) * amount)
}

fn pixel([r, g, b]: [f32; 3]) -> Rgba8Pixel {
    Rgba8Pixel::new(r.round() as u8, g.round() as u8, b.round() as u8, 255)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: Size = Size {
        width: 400,
        height: 100,
        scale: 1.0,
    };

    fn paint(bar: f32, peak: f32) -> SharedPixelBuffer<Rgba8Pixel> {
        let levels = Levels {
            bars: vec![FLOOR_DB, bar, FLOOR_DB, FLOOR_DB],
            peak,
            powers: Vec::new(),
        };
        let image = Painter::default().paint(SIZE, &levels, None);
        image.to_rgba8().unwrap()
    }

    /// The pixel in the topmost lit segment of the second bar.
    fn top_of_bar(picture: &SharedPixelBuffer<Rgba8Pixel>) -> (usize, Rgba8Pixel) {
        let dark = pixel(BACKGROUND);
        let line = pixel(mix(BACKGROUND, CLIP_LINE, CLIP_LINE_OPACITY));
        let column = (0..SIZE.height).map(|y| picture.as_slice()[y * SIZE.width + 150]);
        let lit = column.enumerate().find(|(_, p)| *p != dark && *p != line);
        lit.expect("the bar is lit")
    }

    #[test]
    fn the_tallest_bar_has_the_colour_of_the_peak() {
        let (_, quiet) = top_of_bar(&paint(-30.0, -30.0));
        assert!(quiet.g > 2 * quiet.r, "green: {quiet:?}");
        let (_, close) = top_of_bar(&paint(-30.0, -7.0));
        assert!(
            close.r > 2 * close.b && close.g > 2 * close.b,
            "yellow: {close:?}"
        );
        let (_, clipping) = top_of_bar(&paint(-30.0, 3.0));
        assert!(clipping.r > 2 * clipping.g, "red: {clipping:?}");
    }

    #[test]
    fn a_bar_is_as_high_as_its_level() {
        let height = |level| top_of_bar(&paint(level, level)).0;
        assert!(height(-1.0) <= 13);
        assert!(height(-33.0).abs_diff(54) <= 5);
        assert!(height(-60.0) >= 85);
    }

    #[test]
    fn samples_beyond_full_scale_pass_the_clipping_line() {
        let rows = |low, high| wave_rows(Extent { low, high }, 7.0, 100, 1);
        assert_eq!(rows(-1.0, 1.0), (7, 93));
        assert_eq!(rows(-9.0, 9.0), (0, 100));
        assert_eq!(rows(0.0, 0.0), (50, 51));
        assert_eq!(wave_rows(Extent::default(), 7.0, 100, 1), (0, 0));
    }
}
