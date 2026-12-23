//! The network on ONNX Runtime, which computes on the processor. The library is
//! opened at run time, and the network's graph is part of the program.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use flate2::read::GzDecoder;
use ort::environment::{self, Environment};
use ort::session::Session;
use ort::value::TensorRef;

use crate::{
    Engine, Error, FREQ_BINS, Model, Result, Spectrum, TRAINED_WINDOW, frames_for, weights,
};

/// `ort` allows one environment per process, even after the first is dropped.
static ENVIRONMENT: Mutex<Option<Environment>> = Mutex::new(None);

/// Runs the network on ONNX Runtime's CPU provider.
pub struct OnnxEngine {
    session: Session,
}

impl OnnxEngine {
    /// `file` is the upstream safetensors file of `model`. The networks written by
    /// `tools/export_onnx.py` hold no weights and refer to them by position.
    pub fn new(
        file: &[u8],
        model: Model,
        window: usize,
        threads: usize,
        library: Option<&Path>,
    ) -> Result<Self> {
        let network = network(model, window)
            .ok_or_else(|| Error::Engine(format!("no network for a window of {window} frames")))?;
        let mut graph = Vec::new();
        GzDecoder::new(network).read_to_end(&mut graph)?;
        let weights: Arc<[u8]> = weights::as_f32(file)?.into();
        let environment = shared_environment(library)?;
        let session = Session::builder(&environment)
            .map_err(engine_error)?
            .with_intra_threads(threads)
            .map_err(engine_error)?
            // Waiting threads would keep the cores busy between hops.
            .with_intra_op_spinning(false)
            .map_err(engine_error)?
            .with_external_initializer_file_in_memory("weights", weights)
            .map_err(engine_error)?
            .commit_from_memory(&graph)
            .map_err(engine_error)?;
        Ok(Self { session })
    }
}

fn network(model: Model, window: usize) -> Option<&'static [u8]> {
    use Model::{FourStems, SixStems};
    Some(match (model, window) {
        (SixStems, 88_200) => include_bytes!("networks/htdemucs_6s/88200.onnx.gz"),
        (SixStems, 132_300) => include_bytes!("networks/htdemucs_6s/132300.onnx.gz"),
        (SixStems, 220_500) => include_bytes!("networks/htdemucs_6s/220500.onnx.gz"),
        (SixStems, TRAINED_WINDOW) => include_bytes!("networks/htdemucs_6s/343980.onnx.gz"),
        (FourStems, 88_200) => include_bytes!("networks/htdemucs/88200.onnx.gz"),
        (FourStems, 132_300) => include_bytes!("networks/htdemucs/132300.onnx.gz"),
        (FourStems, 220_500) => include_bytes!("networks/htdemucs/220500.onnx.gz"),
        (FourStems, TRAINED_WINDOW) => include_bytes!("networks/htdemucs/343980.onnx.gz"),
        _ => return None,
    })
}

impl Engine for OnnxEngine {
    fn run(&mut self, spectrum: Vec<f32>, wave: Vec<f32>, samples: usize) -> Result<Spectrum> {
        let spectrum =
            TensorRef::from_array_view(([1, 4, FREQ_BINS, frames_for(samples)], &*spectrum))
                .map_err(engine_error)?;
        let wave = TensorRef::from_array_view(([1, 2, samples], &*wave)).map_err(engine_error)?;
        let out = self
            .session
            .run(ort::inputs!["spectrum" => spectrum, "wave" => wave])
            .map_err(engine_error)?;
        let read = |name: &str| -> Result<Vec<f32>> {
            let (_, data) = out[name]
                .try_extract_tensor::<f32>()
                .map_err(engine_error)?;
            Ok(data.to_vec())
        };
        Ok(Spectrum {
            spectrum: read("stem_spectra")?,
            wave: read("stem_waves")?,
        })
    }
}

/// `ORT_DYLIB_PATH` names another library than `library`.
fn shared_environment(library: Option<&Path>) -> Result<Environment> {
    let mut shared = ENVIRONMENT.lock().map_err(engine_error)?;
    if shared.is_none() {
        let chosen = std::env::var_os("ORT_DYLIB_PATH").map(PathBuf::from);
        let library = chosen.as_deref().or(library);
        let library = library.ok_or_else(|| Error::NoOnnxRuntime(String::new()))?;
        // `ort` panics later on if this fails, so its error matters here.
        let builder =
            environment::init_from(library).map_err(|e| Error::NoOnnxRuntime(format!(": {e}")))?;
        *shared = Some(builder.build().map_err(engine_error)?);
    }
    shared
        .clone()
        .ok_or_else(|| Error::Engine("no environment".into()))
}

fn engine_error(error: impl std::fmt::Display) -> Error {
    Error::Engine(error.to_string())
}
