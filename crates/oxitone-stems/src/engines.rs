//! Loads the engines. Nothing here runs before the user wants a stem removed,
//! except for [`prepare_environment`], which only looks at a few paths.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::{Engine, EngineKind, Error, Loader, Result, Separator, selftest};

/// The first pass takes longer than this only if the driver has to build the
/// kernels, which it does once per version of the program. It then optimises
/// them while they run, and around the 20th pass some take twice as long as
/// usual. That should not happen while audio depends on them.
const KERNELS_WERE_BUILT: Duration = Duration::from_secs(2);
const WARM_UP: usize = 60;

/// Where the engines find what they need.
#[derive(Clone, Debug)]
pub struct Engines {
    /// The author's safetensors file.
    pub weights: PathBuf,
    /// Keeps tuning results and compiled kernels. Without them the first pass
    /// takes minutes. The first engine loaded in a process decides.
    pub cache: PathBuf,
}

impl Engines {
    pub fn loader(self) -> Loader {
        Box::new(move |kind, window| self.load(kind, window))
    }

    /// Loads an engine, tunes it for the window and tests it.
    pub fn load(&self, kind: EngineKind, window: usize) -> Result<Box<dyn Engine>> {
        let engine = self.load_untested(kind, window)?;
        let mut separator = Separator::new(engine);
        let start = Instant::now();
        selftest::check(&mut separator, window)?;
        if kind == EngineKind::Vulkan && start.elapsed() > KERNELS_WERE_BUILT {
            let [left, right] = selftest::signal(window);
            for _ in 0..WARM_UP {
                separator.separate(&left, &right)?;
            }
        }
        Ok(separator.into_engine())
    }

    pub fn load_untested(&self, kind: EngineKind, window: usize) -> Result<Box<dyn Engine>> {
        match kind {
            #[cfg(feature = "cuda")]
            EngineKind::Cuda => {
                gpu::open_cuda()?;
                gpu::keep_caches(&self.cache);
                gpu::burn::<burn::backend::Cuda<f32, i32>>(&self.weights()?, Default::default())
            }
            #[cfg(feature = "vulkan")]
            EngineKind::Vulkan => {
                gpu::keep_caches(&self.cache);
                let device = gpu::open_vulkan()?;
                gpu::burn::<burn::backend::Vulkan<f32, i32>>(&self.weights()?, device)
            }
            #[cfg(feature = "onnx")]
            EngineKind::Cpu => Ok(Box::new(crate::OnnxEngine::new(
                &self.weights()?,
                window,
                physical_cores(),
            )?)),
            #[allow(unreachable_patterns, reason = "depends on the features")]
            _ => Err(Error::Engine(format!(
                "{kind:?} is not in this build (window {window})"
            ))),
        }
    }

    #[allow(dead_code, reason = "unused without an engine")]
    fn weights(&self) -> Result<Vec<u8>> {
        std::fs::read(&self.weights)
            .map_err(|e| Error::Weights(format!("{}: {e}", self.weights.display())))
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

    use burn::prelude::Backend;
    use cubecl::config::GlobalConfig;
    use cubecl::config::cache::CacheConfig;

    use crate::{BurnEngine, Engine, Error, Result};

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

    pub fn burn<B: Backend>(weights: &[u8], device: B::Device) -> Result<Box<dyn Engine>>
    where
        BurnEngine<B>: 'static,
    {
        Ok(Box::new(BurnEngine::<B>::new(weights, device)?))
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

    #[cfg(feature = "vulkan")]
    pub fn open_vulkan() -> Result<burn::backend::wgpu::WgpuDevice> {
        use std::sync::Mutex;

        use burn::backend::wgpu::{WgpuDevice, graphics, init_setup};

        // Can be set up only once, and stays for the life of the process.
        static HAS_GPU: Mutex<Option<bool>> = Mutex::new(None);
        let device = WgpuDevice::DefaultDevice;
        let mut has_gpu = HAS_GPU.lock().map_err(|e| Error::Engine(e.to_string()))?;
        let found = *has_gpu.get_or_insert_with(|| {
            let setup = init_setup::<graphics::Vulkan>(&device, Default::default());
            // Mesa offers the CPU as a device, which is far too slow.
            !format!("{:?}", setup.adapter.get_info().device_type).contains("Cpu")
        });
        match found {
            true => Ok(device),
            false => Err(Error::Engine("there is no GPU with Vulkan".into())),
        }
    }
}
