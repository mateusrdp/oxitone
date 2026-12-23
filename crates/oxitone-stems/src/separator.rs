//! The transforms around the network, the same for every engine: from audio to
//! what an [`Engine`] takes, and from what it returns to stems.

use demucs_core::dsp::cac::cac_data_to_complex;
use demucs_core::dsp::stft::Stft;

use crate::Result;

const N_FFT: usize = 4096;
const HOP: usize = N_FFT / 4;

/// Frequency bins per spectrum frame, without the Nyquist bin.
pub const FREQ_BINS: usize = N_FFT / 2;

/// Spectrum frames in a window of `samples`.
pub fn frames_for(samples: usize) -> usize {
    samples.div_ceil(HOP)
}

/// Computes the network, without the transforms around it.
pub trait Engine {
    /// `spectrum` is `[4, FREQ_BINS, frames]` (left real, left imaginary, right
    /// real, right imaginary) and `wave` is `[2, samples]`, both row-major.
    /// The result has the same layout with one more leading axis for the stems.
    fn run(&mut self, spectrum: Vec<f32>, wave: Vec<f32>, samples: usize) -> Result<Spectrum>;
}

impl<E: Engine + ?Sized> Engine for Box<E> {
    fn run(&mut self, spectrum: Vec<f32>, wave: Vec<f32>, samples: usize) -> Result<Spectrum> {
        (**self).run(spectrum, wave, samples)
    }
}

/// What the network returns for every stem: a spectrum and a waveform, whose
/// sum is the stem.
pub struct Spectrum {
    pub spectrum: Vec<f32>,
    pub wave: Vec<f32>,
}

pub struct StemAudio {
    pub left: Vec<f32>,
    pub right: Vec<f32>,
}

pub struct Separator<E> {
    engine: E,
    stft: Stft,
}

impl<E: Engine> Separator<E> {
    pub fn new(engine: E) -> Self {
        Self {
            engine,
            stft: Stft::new(N_FFT, HOP),
        }
    }

    pub fn into_engine(self) -> E {
        self.engine
    }

    /// Separates one 44.1 kHz window at its own length, without padding it to
    /// the trained one. Stems come in the order of [`Model::stems`](crate::Model::stems).
    pub fn separate(&mut self, left: &[f32], right: &[f32]) -> Result<Vec<StemAudio>> {
        assert_eq!(left.len(), right.len(), "channels differ in length");
        let samples = left.len();
        let frames = frames_for(samples);

        let mut spectrum = vec![0.0; 4 * FREQ_BINS * frames];
        let channel_len = 2 * FREQ_BINS * frames;
        for (channel, out) in [left, right]
            .into_iter()
            .zip(spectrum.chunks_exact_mut(channel_len))
        {
            let bins = self.stft.forward(channel)?;
            let (re, im) = out.split_at_mut(FREQ_BINS * frames);
            for (frame, bins) in bins.as_chunks::<FREQ_BINS>().0.iter().enumerate() {
                for (bin, value) in bins.iter().enumerate() {
                    re[bin * frames + frame] = value.re;
                    im[bin * frames + frame] = value.im;
                }
            }
        }

        let out = self.engine.run(spectrum, [left, right].concat(), samples)?;

        let mut channels = out
            .spectrum
            .chunks_exact(channel_len)
            .zip(out.wave.chunks_exact(samples))
            .map(|(spectrum, wave)| -> Result<Vec<f32>> {
                let bins = cac_data_to_complex(spectrum, FREQ_BINS, frames);
                let mut audio = self.stft.inverse(&bins, samples)?;
                for (sample, wave) in audio.iter_mut().zip(wave) {
                    *sample += wave;
                }
                Ok(audio)
            });
        let mut stems = Vec::new();
        while let (Some(left), Some(right)) = (channels.next(), channels.next()) {
            stems.push(StemAudio {
                left: left?,
                right: right?,
            });
        }
        Ok(stems)
    }
}
