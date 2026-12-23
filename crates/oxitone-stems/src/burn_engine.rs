//! The network on Burn, which computes on the graphics card through CUDA or
//! Vulkan.
//!
//! UNTESTED: every card but the RTX 3080 Ti.
//! - Done: two families of kernels that were wrong there are left out (D127,
//!   D163), and [`crate::selftest`] refuses an engine that calculates wrongly.
//! - Known: Vulkan and CUDA are right on that card, at every window.
//! - Unknown: whether another card or driver prefers a kernel that nobody has
//!   checked.
//! - Left: steps 1 and 2 of "What is left to do" in `docs/gpu-support.md`.

use burn::prelude::Backend;
use burn::tensor::{Tensor, TensorData};
use demucs_core::model::htdemucs::HTDemucs;
use demucs_core::weights::load::load_model;

use crate::{Engine, Error, FREQ_BINS, Model, Result, Spectrum, frames_for, weights};

/// Runs `demucs-core`'s network on a Burn backend.
///
/// Its own `Demucs` type pads every window to 7.8 s. The network underneath
/// takes any length, so this calls it directly.
pub struct BurnEngine<B: Backend> {
    /// Only empty while it is dropped.
    model: Option<HTDemucs<B>>,
    stems: usize,
    device: B::Device,
}

impl<B: Backend> BurnEngine<B> {
    /// `file` is the upstream safetensors file of `model`.
    pub fn new(file: &[u8], model: Model, device: B::Device) -> Result<Self> {
        let info = model.info();
        let named = weights::with_signature(file, info.signatures[0])?;
        let network = load_model(&named, info, &device)
            .map_err(|e| Error::Weights(e.to_string()))?
            .remove(0);
        Ok(Self {
            model: Some(network),
            stems: model.stems().len(),
            device,
        })
    }

    fn model(&self) -> Result<&HTDemucs<B>> {
        let model = self.model.as_ref();
        model.ok_or_else(|| Error::Engine("already dropped".into()))
    }
}

/// Burn keeps the memory it took on the card unless it is told to give it back.
impl<B: Backend> Drop for BurnEngine<B> {
    fn drop(&mut self) {
        self.model = None;
        let _ = B::sync(&self.device);
        // CubeCL frees what is queued before it empties its pools, so the
        // first call only queues most of the memory.
        for _ in 0..2 {
            B::memory_cleanup(&self.device);
            let _ = B::sync(&self.device);
        }
    }
}

impl<B: Backend> Engine for BurnEngine<B> {
    fn run(&mut self, spectrum: Vec<f32>, wave: Vec<f32>, samples: usize) -> Result<Spectrum> {
        let frames = frames_for(samples);
        let spectrum = Tensor::<B, 4>::from_data(
            TensorData::new(spectrum, [1, 4, FREQ_BINS, frames]),
            &self.device,
        );
        let wave = Tensor::<B, 3>::from_data(TensorData::new(wave, [1, 2, samples]), &self.device);
        let (spectrum, wave) = self.model()?.forward(spectrum, wave)?;
        Ok(Spectrum {
            spectrum: read(spectrum.reshape([self.stems * 4 * FREQ_BINS * frames]))?,
            wave: read(wave.reshape([self.stems * 2 * samples]))?,
        })
    }
}

fn read<B: Backend>(tensor: Tensor<B, 1>) -> Result<Vec<f32>> {
    let error = |e: String| Error::Engine(e);
    tensor
        .try_into_data()
        .map_err(|e| error(e.to_string()))?
        .convert::<f32>()
        .to_vec()
        .map_err(|e| error(format!("{e:?}")))
}
