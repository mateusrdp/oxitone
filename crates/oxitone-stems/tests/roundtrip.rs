//! The transforms around the network, with an engine that passes its input on.

use oxitone_stems::{Engine, Result, STEMS, Separator, Spectrum};

struct PassSpectrum;

impl Engine for PassSpectrum {
    fn run(&mut self, spectrum: Vec<f32>, wave: Vec<f32>, _samples: usize) -> Result<Spectrum> {
        Ok(Spectrum {
            spectrum: spectrum.repeat(STEMS.len()),
            wave: vec![0.0; wave.len() * STEMS.len()],
        })
    }
}

#[test]
fn every_window_length_comes_back_unchanged_away_from_its_edges() {
    // The model drops the border frames of the spectrum, so the first and last
    // samples do not come back in the official code either.
    const EDGE: usize = 4096;
    let mut separator = Separator::new(PassSpectrum);
    // 7.8, 5, 3 and 2 s, and one that no stride divides.
    for samples in [343_980, 220_500, 132_300, 88_200, 100_003] {
        let left: Vec<f32> = (0..samples)
            .map(|i| (i as f32 * 0.05).sin() * 0.5)
            .collect();
        let right: Vec<f32> = (0..samples)
            .map(|i| (i as f32 * 0.31).cos() * 0.3)
            .collect();
        let stems = separator.separate(&left, &right).unwrap();
        assert_eq!(stems.len(), STEMS.len());
        for stem in &stems {
            for (out, input) in [(&stem.left, &left), (&stem.right, &right)] {
                assert_eq!(out.len(), samples);
                let worst = out
                    .iter()
                    .zip(input.iter())
                    .skip(EDGE)
                    .take(samples - 2 * EDGE)
                    .map(|(a, b)| (a - b).abs())
                    .fold(0.0, f32::max);
                assert!(worst < 1e-5, "{samples} samples: off by {worst}");
            }
        }
    }
}
