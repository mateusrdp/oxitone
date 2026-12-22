use std::path::Path;
use std::sync::Mutex;

use ort::environment::{self, Environment};
use ort::session::Session;
use ort::value::TensorRef;

use crate::{Engine, Error, FREQ_BINS, Result, Spectrum, frames_for};

/// `ort` allows one environment per process, even after the first is dropped.
static ENVIRONMENT: Mutex<Option<Environment>> = Mutex::new(None);

/// Runs the network exported by `tools/export_onnx.py` on ONNX Runtime's CPU
/// provider. `ORT_DYLIB_PATH` names the runtime library.
pub struct OnnxEngine {
    session: Session,
}

impl OnnxEngine {
    pub fn new(file: &Path, threads: usize) -> Result<Self> {
        let environment = shared_environment()?;
        let session = Session::builder(&environment)
            .map_err(engine_error)?
            .with_intra_threads(threads)
            .map_err(engine_error)?
            .commit_from_file(file)
            .map_err(engine_error)?;
        Ok(Self { session })
    }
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

fn shared_environment() -> Result<Environment> {
    let mut shared = ENVIRONMENT.lock().map_err(engine_error)?;
    if shared.is_none() {
        *shared = Some(environment::init().build().map_err(engine_error)?);
    }
    shared
        .clone()
        .ok_or_else(|| Error::Engine("no environment".into()))
}

fn engine_error(error: impl std::fmt::Display) -> Error {
    Error::Engine(error.to_string())
}
