//! Measures the engines and compares them with the official code. Not part of
//! the app.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use clap::{Parser, Subcommand, ValueEnum};
use oxitone_stems::{BurnEngine, Engine, Error, Result, SAMPLE_RATE, STEMS, Separator, StemAudio};
use safetensors::SafeTensors;

#[derive(Parser)]
struct Args {
    #[arg(long, value_enum)]
    engine: EngineKind,
    /// GPU engines only.
    #[arg(long, value_enum, default_value = "f32")]
    precision: Precision,
    /// ONNX Runtime only; Burn's CPU backends use every core.
    #[arg(long, default_value_t = std::thread::available_parallelism().map_or(1, |n| n.get()))]
    threads: usize,
    /// The safetensors file, or for `onnx` the folder written by `export_onnx.py`.
    #[arg(long)]
    weights: PathBuf,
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
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum EngineKind {
    Ndarray,
    Cpu,
    Vulkan,
    Cuda,
    Onnx,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum Precision {
    F32,
    F16,
}

fn main() -> Result<()> {
    let args = Args::parse();
    match &args.command {
        Task::Compare { references } => compare(&args, references),
        Task::Speed { window, passes } => speed(&args, *window, *passes),
    }
}

fn load(args: &Args, window: usize) -> Result<Separator<Box<dyn Engine>>> {
    Ok(Separator::new(engine(args, window)?))
}

/// `window` picks the ONNX file, which is exported for one length.
fn engine(args: &Args, window: usize) -> Result<Box<dyn Engine>> {
    match (args.engine, args.precision) {
        #[cfg(feature = "ndarray")]
        (EngineKind::Ndarray, Precision::F32) => burn::<burn::backend::NdArray<f32>>(&args.weights),
        #[cfg(feature = "cpu")]
        (EngineKind::Cpu, Precision::F32) => burn::<burn::backend::Cpu<f32, i32>>(&args.weights),
        #[cfg(feature = "vulkan")]
        (EngineKind::Vulkan, Precision::F32) => {
            burn::<burn::backend::Vulkan<f32, i32>>(&args.weights)
        }
        #[cfg(feature = "vulkan")]
        (EngineKind::Vulkan, Precision::F16) => {
            burn::<burn::backend::Vulkan<half::f16, i32>>(&args.weights)
        }
        #[cfg(feature = "cuda")]
        (EngineKind::Cuda, Precision::F32) => burn::<burn::backend::Cuda<f32, i32>>(&args.weights),
        #[cfg(feature = "cuda")]
        (EngineKind::Cuda, Precision::F16) => {
            burn::<burn::backend::Cuda<half::f16, i32>>(&args.weights)
        }
        #[cfg(feature = "onnx")]
        (EngineKind::Onnx, Precision::F32) => Ok(Box::new(oxitone_stems::OnnxEngine::new(
            &args.weights.join(format!("{window}.onnx")),
            args.threads,
        )?)),
        (engine, precision) => Err(Error::Engine(format!(
            "{engine:?} with {precision:?} is not in this build (window {window})"
        ))),
    }
}

#[allow(dead_code, reason = "unused without a Burn backend")]
fn burn<B: burn::prelude::Backend>(weights: &Path) -> Result<Box<dyn Engine>>
where
    BurnEngine<B>: 'static,
{
    Ok(Box::new(BurnEngine::<B>::new(
        &read(weights)?,
        Default::default(),
    )?))
}

fn read(path: &Path) -> Result<Vec<u8>> {
    std::fs::read(path).map_err(|e| Error::Weights(format!("{}: {e}", path.display())))
}

fn compare(args: &Args, references: &[PathBuf]) -> Result<()> {
    let mut worst = 0.0f32;
    for path in references {
        let file = read(path)?;
        let tensors = SafeTensors::deserialize(&file).map_err(|e| Error::Weights(e.to_string()))?;
        let floats = |name: &str| -> Result<Vec<f32>> {
            let view = tensors
                .tensor(name)
                .map_err(|e| Error::Weights(e.to_string()))?;
            let bytes = view.data().as_chunks::<4>().0;
            Ok(bytes.iter().map(|b| f32::from_le_bytes(*b)).collect())
        };
        let mix = floats("mix")?;
        let expected = floats("stems")?;
        let window = mix.len() / 2;
        let (left, right) = mix.split_at(window);
        let stems = load(args, window)?.separate(left, right)?;

        println!("{window} frames ({:.1} s)", seconds(window));
        for ((name, stem), expected) in STEMS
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
