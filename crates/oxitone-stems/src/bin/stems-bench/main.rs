//! Measures the engines and compares them with the official code. Not part of
//! the app.

mod play;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use clap::{Parser, Subcommand, ValueEnum};
use oxitone_stems::{
    BurnEngine, Engine, EngineKind, EngineSpec, Engines, Error, Model, Result, SAMPLE_RATE,
    Separator, Settings, StemAudio, Tuning, WINDOWS, prepare_environment, selftest,
};
use safetensors::SafeTensors;

#[derive(Parser)]
struct Args {
    #[arg(long, value_enum)]
    engine: Kind,
    /// GPU engines only.
    #[arg(long, value_enum, default_value = "f32")]
    precision: Precision,
    /// ONNX Runtime only; Burn's CPU backends use every core.
    #[arg(long, default_value_t = std::thread::available_parallelism().map_or(1, |n| n.get()))]
    threads: usize,
    /// The author's safetensors file.
    #[arg(long)]
    weights: PathBuf,
    /// The one that the weights belong to.
    #[arg(long, value_enum, default_value = "htdemucs_6s")]
    model: Network,
    /// Where `self-test` and `play` keep tuning results and compiled kernels.
    #[arg(long, default_value = "target/m18/cache")]
    cache: PathBuf,
    #[command(subcommand)]
    command: Task,
}

#[derive(Subcommand)]
enum Task {
    /// Largest difference per stem from the files written by `reference.py`.
    Compare { references: Vec<PathBuf> },
    /// Time per pass for one window. Run once per window: memory figures are
    /// the peak of the whole process.
    Speed {
        /// Window in frames at 44.1 kHz.
        #[arg(long)]
        window: usize,
        #[arg(long, default_value_t = 100)]
        passes: usize,
    },
    /// Loads an engine as the app would and prints its error.
    SelfTest {
        #[arg(long, default_value_t = 220_500)]
        window: usize,
    },
    /// Writes the self-test's signal for `reference.py`.
    TestSignal { out: PathBuf },
    /// Writes the self-test's stored results from the files of `reference.py`.
    Signatures { references: PathBuf, out: PathBuf },
    /// Streams a file in real time.
    Play(play::Play),
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum Kind {
    Ndarray,
    Cpu,
    Vulkan,
    Cuda,
    Onnx,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum Network {
    #[value(name = "htdemucs_6s")]
    SixStems,
    #[value(name = "htdemucs")]
    FourStems,
}

impl From<Network> for Model {
    fn from(network: Network) -> Self {
        match network {
            Network::SixStems => Model::SixStems,
            Network::FourStems => Model::FourStems,
        }
    }
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum Precision {
    F32,
    F16,
}

/// Shows what the engines warn about, such as a tuning that is made anew.
struct Warnings;

impl log::Log for Warnings {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        metadata.target().starts_with("oxitone")
    }

    fn log(&self, record: &log::Record) {
        if self.enabled(record.metadata()) {
            eprintln!("{}", record.args());
        }
    }

    fn flush(&self) {}
}

fn main() -> Result<()> {
    if log::set_logger(&Warnings).is_ok() {
        log::set_max_level(log::LevelFilter::Warn);
    }
    let args = Args::parse();
    let cache = std::path::absolute(&args.cache)?;
    // SAFETY: no thread was started yet.
    unsafe { prepare_environment(&cache) };
    let engines = Engines {
        weights: [(args.model.into(), args.weights.clone())].into(),
        cache,
        onnx_runtime: None,
    };
    match &args.command {
        Task::Compare { references } => compare(&args, references),
        Task::Speed { window, passes } => speed(&args, *window, *passes),
        Task::SelfTest { window } => self_test(&args, &engines, *window),
        Task::TestSignal { out } => test_signal(out),
        Task::Signatures { references, out } => signatures(references, out),
        Task::Play(task) => play::play(
            task,
            engines,
            Settings::new(args.engine.shipped()?, args.model.into()),
        ),
    }
}

fn load(args: &Args, window: usize) -> Result<Separator<Box<dyn Engine>>> {
    Ok(Separator::new(engine(args, window)?))
}

/// `window` picks the ONNX network, which is exported for one length.
fn engine(args: &Args, window: usize) -> Result<Box<dyn Engine>> {
    if let Ok(kind) = args.engine.shipped() {
        let model = args.model.into();
        let spec = EngineSpec {
            kind,
            model,
            window,
        };
        if let Some(tuning) = Tuning::new(&args.cache, spec) {
            tuning.select();
        }
    }
    match (args.engine, args.precision) {
        #[cfg(feature = "ndarray")]
        (Kind::Ndarray, Precision::F32) => burn::<burn::backend::NdArray<f32>>(args),
        #[cfg(feature = "cpu")]
        (Kind::Cpu, Precision::F32) => burn::<burn::backend::Cpu<f32, i32>>(args),
        #[cfg(feature = "vulkan")]
        (Kind::Vulkan, Precision::F32) => burn::<burn::backend::Vulkan<f32, i32>>(args),
        #[cfg(feature = "vulkan")]
        (Kind::Vulkan, Precision::F16) => burn::<burn::backend::Vulkan<half::f16, i32>>(args),
        #[cfg(feature = "cuda")]
        (Kind::Cuda, Precision::F32) => burn::<burn::backend::Cuda<f32, i32>>(args),
        #[cfg(feature = "cuda")]
        (Kind::Cuda, Precision::F16) => burn::<burn::backend::Cuda<half::f16, i32>>(args),
        #[cfg(feature = "onnx")]
        (Kind::Onnx, Precision::F32) => Ok(Box::new(oxitone_stems::OnnxEngine::new(
            &read(&args.weights)?,
            args.model.into(),
            window,
            args.threads,
            None,
        )?)),
        (engine, precision) => Err(Error::Engine(format!(
            "{engine:?} with {precision:?} is not in this build (window {window})"
        ))),
    }
}

#[allow(dead_code, reason = "unused without a Burn backend")]
fn burn<B: burn::prelude::Backend>(args: &Args) -> Result<Box<dyn Engine>>
where
    BurnEngine<B>: 'static,
{
    Ok(Box::new(BurnEngine::<B>::new(
        &read(&args.weights)?,
        args.model.into(),
        Default::default(),
    )?))
}

fn read(path: &Path) -> Result<Vec<u8>> {
    std::fs::read(path).map_err(|e| Error::Weights(format!("{}: {e}", path.display())))
}

impl Kind {
    fn shipped(self) -> Result<EngineKind> {
        match self {
            Kind::Cuda => Ok(EngineKind::Cuda),
            Kind::Vulkan => Ok(EngineKind::Vulkan),
            Kind::Onnx => Ok(EngineKind::Cpu),
            _ => Err(Error::Engine(format!("{self:?} is only for measurements"))),
        }
    }
}

fn self_test(args: &Args, engines: &Engines, window: usize) -> Result<()> {
    let spec = EngineSpec {
        kind: args.engine.shipped()?,
        model: args.model.into(),
        window,
    };
    let start = Instant::now();
    let engine = engines.load(spec)?;
    let loading = start.elapsed();
    let start = Instant::now();
    let error = selftest::check(&mut Separator::new(engine), spec.model, window)?;
    println!(
        "{:?} {window}: error {error:.1e}, load with tuning and test {:.2} s, next pass {:.2} s",
        args.engine,
        loading.as_secs_f64(),
        start.elapsed().as_secs_f64()
    );
    Ok(())
}

/// A WAV with 32-bit floats per window.
fn test_signal(out: &Path) -> Result<()> {
    std::fs::create_dir_all(out)?;
    for window in WINDOWS {
        let [left, right] = selftest::signal(window);
        let size = (window * 8) as u32;
        let mut file = Vec::new();
        file.extend(b"RIFF");
        file.extend((36 + size).to_le_bytes());
        file.extend(b"WAVEfmt \x10\0\0\0\x03\0\x02\0");
        file.extend(SAMPLE_RATE.to_le_bytes());
        file.extend((SAMPLE_RATE * 8).to_le_bytes());
        file.extend(b"\x08\0\x20\0data");
        file.extend(size.to_le_bytes());
        let frames = left.iter().zip(&right);
        file.extend(frames.flat_map(|(l, r)| [l.to_le_bytes(), r.to_le_bytes()].concat()));
        std::fs::write(out.join(format!("{window}.wav")), file)?;
    }
    Ok(())
}

fn signatures(references: &Path, out: &Path) -> Result<()> {
    for window in WINDOWS {
        let (_, stems) = reference(&references.join(format!("{window}.safetensors")))?;
        let stems: Vec<_> = stems
            .chunks_exact(2 * window)
            .map(|stem| StemAudio {
                left: stem[..window].to_vec(),
                right: stem[window..].to_vec(),
            })
            .collect();
        let signature = selftest::signature(&stems);
        let bytes: Vec<u8> = signature.iter().flat_map(|v| v.to_le_bytes()).collect();
        std::fs::write(out.join(format!("{window}.f32")), bytes)?;
    }
    Ok(())
}

/// Input and stems of a file written by `reference.py`.
fn reference(path: &Path) -> Result<(Vec<f32>, Vec<f32>)> {
    let file = read(path)?;
    let tensors = SafeTensors::deserialize(&file).map_err(|e| Error::Weights(e.to_string()))?;
    let floats = |name: &str| -> Result<Vec<f32>> {
        let view = tensors
            .tensor(name)
            .map_err(|e| Error::Weights(e.to_string()))?;
        let bytes = view.data().as_chunks::<4>().0;
        Ok(bytes.iter().map(|b| f32::from_le_bytes(*b)).collect())
    };
    Ok((floats("mix")?, floats("stems")?))
}

fn compare(args: &Args, references: &[PathBuf]) -> Result<()> {
    let mut worst = 0.0f32;
    for path in references {
        let (mix, expected) = reference(path)?;
        let window = mix.len() / 2;
        let (left, right) = mix.split_at(window);
        let stems = load(args, window)?.separate(left, right)?;

        println!("{window} frames ({:.1} s)", seconds(window));
        for ((name, stem), expected) in Model::from(args.model)
            .stems()
            .iter()
            .zip(&stems)
            .zip(expected.chunks_exact(2 * window))
        {
            let difference = largest_difference(stem, expected);
            println!("  {name:<7} {difference:.2e}");
            // NaN must not pass as a small difference.
            worst = if difference.is_nan() {
                f32::INFINITY
            } else {
                worst.max(difference)
            };
        }
    }
    println!("largest difference {worst:.2e}, limit 1e-3");
    match worst <= 1e-3 {
        true => Ok(()),
        false => Err(Error::Engine("differs from the official code".into())),
    }
}

fn largest_difference(stem: &StemAudio, expected: &[f32]) -> f32 {
    let audio = stem.left.iter().chain(&stem.right);
    audio
        .zip(expected)
        .map(|(a, b)| (a - b).abs())
        .fold(
            0.0,
            |worst, d| {
                if d.is_nan() || d > worst { d } else { worst }
            },
        )
}

fn speed(args: &Args, window: usize, passes: usize) -> Result<()> {
    let start = Instant::now();
    let mut separator = load(args, window)?;
    let loading = start.elapsed();

    // Noise, so that no engine profits from silence.
    let mut state = 1u32;
    let mut noise = || {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        state as f32 / u32::MAX as f32 - 0.5
    };
    let left: Vec<f32> = (0..window).map(|_| noise()).collect();
    let right: Vec<f32> = (0..window).map(|_| noise()).collect();

    let mut pass = || -> Result<Duration> {
        let start = Instant::now();
        separator.separate(&left, &right)?;
        Ok(start.elapsed())
    };
    let first = pass()?;
    // Tuning and memory pools settle over the first few passes.
    for _ in 0..2 {
        pass()?;
    }
    let mut times = (0..passes).map(|_| pass()).collect::<Result<Vec<_>>>()?;
    times.sort();
    let percentile =
        |p: f64| times[((times.len() as f64 * p).ceil() as usize).clamp(1, times.len()) - 1];

    let ms = |d: Duration| d.as_secs_f64() * 1e3;
    println!(
        "{:?} {:?} window {:.1} s, {passes} passes: best {:.1} ms, median {:.1} ms, p99 {:.1} ms, \
         load {:.0} ms, first pass {:.0} ms, peak RAM {} MB, VRAM {}",
        args.engine,
        args.precision,
        seconds(window),
        ms(times[0]),
        ms(percentile(0.5)),
        ms(percentile(0.99)),
        ms(loading),
        ms(first),
        peak_ram_mb().map_or("?".into(), |mb| mb.to_string()),
        vram().unwrap_or_else(|| "?".into()),
    );
    Ok(())
}

fn seconds(frames: usize) -> f64 {
    frames as f64 / f64::from(SAMPLE_RATE)
}

fn peak_ram_mb() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find(|line| line.starts_with("VmHWM"))?;
    let kb: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
    Some(kb / 1024)
}

/// The whole card's use. Burn's memory pool keeps what it took, so after the
/// passes this includes its peak. Subtract the figure of an idle desktop.
fn vram() -> Option<String> {
    let out = Command::new("nvidia-smi")
        .args(["--query-gpu=memory.used", "--format=csv,noheader"])
        .output()
        .ok()?;
    Some(String::from_utf8(out.stdout).ok()?.trim().to_owned())
}
