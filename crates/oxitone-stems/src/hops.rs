use crate::settings::SHIFT_RANGE;
use crate::{Engine, Result, STEMS, Separator, Timing};

/// Two channels for each stem.
pub const STEM_CHANNELS: usize = 2 * STEMS.len();

/// Separates a stream at 44.1 kHz hop by hop. No thread, clock or resampler,
/// so it also runs offline.
pub struct Hops {
    window: usize,
    lookahead: usize,
    shifts: usize,
    history: [Vec<f32>; 2],
    /// The last pass's result just after what it delivered, interleaved.
    tail: Vec<f32>,
    crossfade: usize,
}

impl Hops {
    pub fn new(timing: &Timing) -> Self {
        Self {
            window: timing.window,
            lookahead: timing.lookahead_units * timing.unit_44k,
            shifts: timing.shifts,
            history: [vec![0.0; timing.window], vec![0.0; timing.window]],
            tail: Vec::new(),
            crossfade: timing.crossfade,
        }
    }

    /// Takes interleaved stereo, and returns `frames` frames of interleaved
    /// stems that end one lookahead before the end of the audio.
    pub fn advance<E: Engine>(
        &mut self,
        separator: &mut Separator<E>,
        audio: &[f32],
        frames: usize,
    ) -> Result<Vec<f32>> {
        let audio = &audio.as_chunks::<2>().0[(audio.len() / 2).saturating_sub(self.window)..];
        for (channel, history) in self.history.iter_mut().enumerate() {
            history.drain(..audio.len());
            history.extend(audio.iter().map(|frame| frame[channel]));
        }

        let end = self.window - self.lookahead;
        let first = end - frames;
        let mut out = vec![0.0; (frames + self.crossfade) * STEM_CHANNELS];
        for pass in 0..self.shifts {
            // As in the official code, a shifted window ends in silence.
            let shift = pass * SHIFT_RANGE / self.shifts;
            let shifted = |history: &[f32]| {
                let mut window = history[shift..].to_vec();
                window.resize(self.window, 0.0);
                window
            };
            let [left, right] = &self.history;
            let stems = separator.separate(&shifted(left), &shifted(right))?;
            let channels = stems.iter().flat_map(|stem| [&stem.left, &stem.right]);
            for (channel, audio) in channels.enumerate() {
                let audio = &audio[first - shift..end + self.crossfade - shift];
                for (out, sample) in out.as_chunks_mut::<STEM_CHANNELS>().0.iter_mut().zip(audio) {
                    out[channel] += sample / self.shifts as f32;
                }
            }
        }

        let tail = out.split_off(frames * STEM_CHANNELS);
        let old = self.tail.as_chunks::<STEM_CHANNELS>().0;
        for (i, (new, old)) in out
            .as_chunks_mut::<STEM_CHANNELS>()
            .0
            .iter_mut()
            .zip(old)
            .enumerate()
        {
            let gain = (i + 1) as f32 / (self.crossfade + 1) as f32;
            for (new, old) in new.iter_mut().zip(old) {
                *new = old + gain * (*new - old);
            }
        }
        self.tail = tail;
        Ok(out)
    }
}
