//! Loads the engines. Nothing here runs before the user wants a stem removed,
//! except for [`prepare_environment`], which only looks at a few paths.
//!
//! UNTESTED: an engine of AMD's own, Burn's `rocm` backend.
//! - Done: nothing. AMD cards use the Vulkan engine.
//! - Known: it needs AMD's ROCm libraries on the user's computer.
//! - Unknown: whether it runs, and whether it is right or faster.
//! - Left: step 6 of "What is left to do" in `docs/gpu-support.md`, and only if
//!   Vulkan is wrong or too slow there.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

#[allow(unused_imports, reason = "unused without an engine")]
use crate::EngineKind;
use crate::cards::{CardCheck, check_cards, nvidia_cards};
use crate::{
    Engine, EngineSpec, Error, Loader, Model, Result, Separator, selftest, tuning::Tuning,
};

/// Where the engines find what they need.
#[derive(Clone, Debug)]
pub struct Engines {
    /// The author's safetensors file of each model.
    pub weights: HashMap<Model, PathBuf>,
    /// Keeps tuning results and compiled kernels. Without them the first pass
    /// takes minutes. The first engine loaded in a process decides.
    pub cache: PathBuf,
    /// `libonnxruntime.so`. `ORT_DYLIB_PATH` comes first.
    pub onnx_runtime: Option<PathBuf>,
    /// Vulkan runs on Mesa's driver for the processor instead of a card. Only
    /// for checking the kernels: a pass takes longer than its audio.
    pub software: bool,
}

impl Engines {
    pub fn loader(self) -> Loader {
        Box::new(move |spec| self.load(spec))
    }

    /// Loads an engine, tunes it for the window and tests it. If its tuning
    /// proves bad, it is made anew, a limited number of times.
    pub fn load(&self, spec: EngineSpec) -> Result<Box<dyn Engine>> {
        match self.tuning(spec)? {
            Some(tuning) => tuning.run(|| self.load_tested(spec)),
            None => self.load_tested(spec),
        }
    }

    /// The tuning that [`Engines::load`] uses. `None` for an engine without one.
    pub fn tuning(&self, spec: EngineSpec) -> Result<Option<Tuning>> {
        let card = match spec.kind {
            #[cfg(feature = "vulkan")]
            EngineKind::Vulkan => Some(gpu::vulkan_card(self.software)?.0),
            _ => None,
        };
        Ok(Tuning::new(&self.cache, spec, card.as_ref()))
    }

    fn load_tested(&self, spec: EngineSpec) -> Result<Box<dyn Engine>> {
        let engine = self.load_untested(spec).map_err(|error| match error {
            Error::Weights(reason) => {
                Error::Weights(format!("{}.safetensors: {reason}", spec.model.name()))
            }
            error => error,
        })?;
        let mut separator = Separator::new(engine);
        selftest::accept(&selftest::measure(&mut separator, spec.model, spec.window)?)?;
        Ok(separator.into_engine())
    }

    /// Whether stem removal was tested on the card that an engine would use.
    /// Asks the driver, so it can take a moment.
    pub fn check_card(&self, kind: EngineKind) -> CardCheck {
        match kind {
            EngineKind::Cpu => CardCheck::Tested,
            EngineKind::Cuda => check_cards(&nvidia_cards(Path::new("/sys/bus/pci/devices"))),
            #[cfg(feature = "vulkan")]
            EngineKind::Vulkan => match gpu::vulkan_card(self.software) {
                Ok((card, _)) => check_cards(&[(card.vendor, card.device, card.name)]),
                Err(error) => CardCheck::Unusable(error.to_string()),
            },
            #[cfg(not(feature = "vulkan"))]
            EngineKind::Vulkan => CardCheck::Unusable("Vulkan is not in this build".into()),
        }
    }

    pub fn load_untested(&self, spec: EngineSpec) -> Result<Box<dyn Engine>> {
        match spec.kind {
            #[cfg(feature = "cuda")]
            EngineKind::Cuda => {
                gpu::open_cuda()?;
                gpu::keep_caches(&self.cache);
                let weights = self.weights(spec.model)?;
                gpu::burn::<burn::backend::Cuda<f32, i32>>(&weights, spec.model, Default::default())
            }
            #[cfg(feature = "vulkan")]
            EngineKind::Vulkan => {
                gpu::keep_caches(&self.cache);
                let device = gpu::open_vulkan(self.software)?;
                let weights = self.weights(spec.model)?;
                gpu::burn::<burn::backend::Vulkan<f32, i32>>(&weights, spec.model, device)
            }
            #[cfg(feature = "onnx")]
            EngineKind::Cpu => Ok(Box::new(crate::OnnxEngine::new(
                &self.weights(spec.model)?,
                spec.model,
                spec.window,
                physical_cores(),
                self.onnx_runtime.as_deref(),
            )?)),
            #[allow(unreachable_patterns, reason = "depends on the features")]
            _ => Err(Error::Engine(format!("{spec:?} is not in this build"))),
        }
    }

    #[allow(dead_code, reason = "unused without an engine")]
    fn weights(&self, model: Model) -> Result<Vec<u8>> {
        let path = self.weights.get(&model).ok_or(Error::NoModel)?;
        std::fs::read(path).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => Error::NoModel,
            _ => Error::Weights(e.to_string()),
        })
    }
}

/// Points Nvidia's libraries to the toolkit and to `cache`, unless the user has
/// set the variables. The Vulkan drivers use the user's cache folder already.
///
/// # Safety
/// Changes environment variables, so no other thread may be running yet.
pub unsafe fn prepare_environment(cache: &Path) {
    let set = |name: &str, value: &Path| {
        if std::env::var_os(name).is_none() {
            // SAFETY: the caller's promise.
            unsafe { std::env::set_var(name, value) };
        }
    };
    set("CUDA_CACHE_PATH", &cache.join("cuda-driver"));
    if let Some(toolkit) = cuda_toolkit() {
        set("CUDA_PATH", &toolkit);
    }
}

/// The CUDA toolkit, if one with the headers and the run-time compiler is there.
pub fn cuda_toolkit() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("CUDA_PATH") {
        let path = PathBuf::from(path);
        return nvrtc(&path).is_some().then_some(path);
    }
    let mut versions: Vec<_> = std::fs::read_dir("/usr/local")
        .into_iter()
        .flatten()
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(|path| {
            path.file_name()
                .is_some_and(|name| name.as_encoded_bytes().starts_with(b"cuda-"))
        })
        .collect();
    versions.sort();
    let fixed = ["/usr/local/cuda", "/opt/cuda", "/usr"].map(PathBuf::from);
    let mut candidates = fixed.into_iter().chain(versions.into_iter().rev());
    candidates.find(|path| nvrtc(path).is_some())
}

fn nvrtc(toolkit: &Path) -> Option<PathBuf> {
    if !toolkit.join("include/cuda.h").exists() {
        return None;
    }
    let folders = ["lib64", "lib", "lib/x86_64-linux-gnu"].map(|folder| toolkit.join(folder));
    let mut libraries = folders.iter().map(|folder| folder.join("libnvrtc.so"));
    libraries.find(|library| library.exists())
}

#[allow(dead_code, reason = "only for the CPU engine")]
fn physical_cores() -> usize {
    let siblings = |cpu: usize| {
        std::fs::read_to_string(format!(
            "/sys/devices/system/cpu/cpu{cpu}/topology/thread_siblings_list"
        ))
    };
    let mut cores: Vec<_> = (0..).map_while(|cpu| siblings(cpu).ok()).collect();
    cores.sort();
    cores.dedup();
    let available = std::thread::available_parallelism().map_or(1, |n| n.get());
    cores.len().clamp(1, available)
}

#[cfg(any(feature = "cuda", feature = "vulkan"))]
mod gpu {
    use std::path::Path;
    use std::sync::Once;
    #[cfg(feature = "vulkan")]
    use std::sync::{Mutex, PoisonError};

    #[cfg(feature = "vulkan")]
    use burn::backend::wgpu::WgpuDevice;
    use burn::prelude::Backend;
    use cubecl::config::GlobalConfig;
    use cubecl::config::cache::CacheConfig;

    #[cfg(feature = "cuda")]
    use crate::Error;
    #[cfg(feature = "vulkan")]
    use crate::cards::{Card, CardKind, card_wish, cards, choose_card};
    use crate::{BurnEngine, Engine, Model, Result};

    /// Burn takes its configuration once per process, before its first use.
    pub fn keep_caches(folder: &Path) {
        static ONCE: Once = Once::new();
        ONCE.call_once(|| {
            let mut config = GlobalConfig::default();
            config.autotune.cache = CacheConfig::File(folder.to_owned());
            config.compilation.cache = Some(CacheConfig::File(folder.to_owned()));
            GlobalConfig::set(config);
        });
    }

    pub fn burn<B: Backend>(
        weights: &[u8],
        model: Model,
        device: B::Device,
    ) -> Result<Box<dyn Engine>>
    where
        BurnEngine<B>: 'static,
    {
        Ok(Box::new(BurnEngine::<B>::new(weights, model, device)?))
    }

    /// Burn panics without the toolkit, so look first. A library that is open
    /// already is found by its name, wherever it is.
    #[cfg(feature = "cuda")]
    pub fn open_cuda() -> Result<()> {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;

        let open = |library: &Path| {
            let name = CString::new(library.as_os_str().as_bytes());
            // SAFETY: a valid string. The library stays open for good.
            name.is_ok_and(|name| unsafe {
                !libc::dlopen(name.as_ptr(), libc::RTLD_NOW | libc::RTLD_GLOBAL).is_null()
            })
        };
        if !open(Path::new("libcuda.so.1")) {
            return Err(Error::NoCuda("there is no Nvidia driver"));
        }
        let toolkit = super::cuda_toolkit().ok_or(Error::NoCuda("the toolkit was not found"))?;
        match super::nvrtc(&toolkit).is_some_and(|library| open(&library)) {
            true => Ok(()),
            false => Err(Error::NoCuda("the toolkit's compiler does not load")),
        }
    }

    /// The card, and what CubeCL calls it. Stays the same for the life of the
    /// process, because CubeCL can set up a device only once.
    #[cfg(feature = "vulkan")]
    pub fn vulkan_card(software: bool) -> Result<(Card, WgpuDevice)> {
        static CARD: Mutex<Option<(Card, WgpuDevice)>> = Mutex::new(None);
        let mut chosen = CARD.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(chosen) = &*chosen {
            return Ok(chosen.clone());
        }
        let cards = cards();
        let index = choose_card(&cards, card_wish().as_deref(), software)?;
        let card = cards[index].clone();
        let same_kind = |other: &&Card| other.kind == card.kind;
        let number = cards[..index].iter().filter(same_kind).count();
        let device = match card.kind {
            CardKind::Separate | CardKind::Unknown => WgpuDevice::DiscreteGpu(number),
            CardKind::BuiltIn => WgpuDevice::IntegratedGpu(number),
            CardKind::Virtual => WgpuDevice::VirtualGpu(number),
            CardKind::Software => WgpuDevice::Cpu,
        };
        log::info!("stem removal: Vulkan on {card}");
        Ok(chosen.insert((card, device)).clone())
    }

    #[cfg(feature = "vulkan")]
    pub fn open_vulkan(software: bool) -> Result<WgpuDevice> {
        use burn::backend::wgpu::{graphics, init_setup};

        static SET_UP: Mutex<bool> = Mutex::new(false);
        let (_, device) = vulkan_card(software)?;
        let mut set_up = SET_UP.lock().unwrap_or_else(PoisonError::into_inner);
        if !*set_up {
            init_setup::<graphics::Vulkan>(&device, Default::default());
            *set_up = true;
        }
        Ok(device)
    }
}
