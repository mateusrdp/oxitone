//! Plays audio through the streaming engine at the pace of a sound card.

use std::path::PathBuf;
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use clap::Args;
use oxitone_stems::{
    Engines, Error, Event, PassTimes, Result, STEMS, Settings, StemRemover, StreamFormat, WINDOWS,
    selftest,
};

#[derive(Args)]
pub struct Play {
    /// 16-bit stereo WAV, repeated until the time is up. Without one, the
    /// self-test's signal.
    #[arg(long)]
    audio: Option<PathBuf>,
    #[arg(long, default_value_t = 60.0)]
    seconds: f64,
    #[arg(long, default_value_t = 48_000)]
    rate: u32,
    #[arg(long, default_value_t = 1024)]
    block: usize,
    #[arg(long, default_value = "vocals")]
    remove: Vec<String>,
    /// Window in frames at 44.1 kHz.
    #[arg(long)]
    window: Option<usize>,
    #[arg(long)]
    hop: Option<f64>,
    #[arg(long)]
    lookahead: Option<f64>,
    #[arg(long)]
    crossfade: Option<f64>,
    #[arg(long)]
    shifts: Option<usize>,
    /// Finds the shortest hop first, and goes on with it for 15 s or more.
    #[arg(long)]
    calibrate: bool,
    /// Writes every pass's end and length in seconds to this file.
    #[arg(long)]
    times: Option<PathBuf>,
    /// Changes one setting every this many seconds.
    #[arg(long)]
    change_every: Option<f64>,
}

pub fn play(args: &Play, engines: Engines, mut settings: Settings) -> Result<()> {
    settings.window = args.window.unwrap_or(settings.window);
    settings.hop_s = args.hop.unwrap_or(settings.hop_s);
    settings.lookahead_s = args.lookahead.unwrap_or(settings.lookahead_s);
    settings.crossfade_s = args.crossfade.unwrap_or(settings.crossfade_s);
    settings.shifts = args.shifts.unwrap_or(settings.shifts);
    let audio = match &args.audio {
        Some(path) => read_wav(path)?,
        // Long enough that it does not repeat while the delay is measured.
        None => {
            let [left, right] = selftest::signal(60 * args.rate as usize);
            left.into_iter().zip(right).map(|(l, r)| [l, r]).collect()
        }
    };
    let format = StreamFormat {
        rate: args.rate,
        max_block: args.block,
        pairs: 1,
    };

    let (sender, events) = channel();
    let report = move |event| drop(sender.send(event));
    let start = Instant::now();
    let (remover, mut processor) = StemRemover::new(format, settings, engines.loader(), report)?;
    for name in &args.remove {
        let stem = settings.model.stems().iter().position(|stem| stem == name);
        remover.set_amount(stem.ok_or(Error::Engine(format!("no stem {name}")))?, 1.0);
    }
    // An engine that settles needs audio to do so.
    let block_time = args.block as f64 / f64::from(args.rate);
    let (timing, settling) = 'ready: {
        let (mut frames, mut settling) = (audio.iter().cycle(), Vec::new());
        for block in 1.. {
            for event in events.try_iter() {
                match event {
                    Event::Running(timing) => break 'ready (timing, settling),
                    Event::Failed(error) => return Err(error),
                    Event::Pass(time) => settling.push(time),
                    _ => {}
                }
            }
            let input = frames.by_ref().take(args.block);
            let (mut left, mut right): (Vec<f32>, Vec<f32>) = input.map(|[l, r]| (l, r)).unzip();
            processor.process(&mut [&mut left, &mut right]);
            let due = start + Duration::from_secs_f64(f64::from(block) * block_time);
            std::thread::sleep(due.saturating_duration_since(Instant::now()));
        }
        unreachable!()
    };
    if let Some(slowest) = settling.iter().max() {
        println!(
            "settled over {} passes, slowest {slowest:.0?}",
            settling.len()
        );
    }
    println!(
        "ready after {:.2} s; hop {:.3} s, reported delay {} frames = {:.1} ms",
        start.elapsed().as_secs_f64(),
        timing.hop_s(),
        timing.delay(),
        timing.delay_s() * 1e3
    );

    if args.calibrate {
        remover.calibrate();
    }
    let mut blocks = (args.seconds / block_time) as usize;
    let after_calibration = (15.0 / block_time) as usize;
    let mut calibrating = args.calibrate;
    // The delay is measured with the last seconds of input and output, where
    // nothing is removed and the output has to be the input.
    let kept = 5 * args.rate as usize;
    let (mut heard, mut given) = (Vec::new(), Vec::new());
    let (mut times, mut all) = (PassTimes::default(), Vec::new());
    let (mut slowest, mut audio_thread_late) = (Duration::ZERO, 0);
    let mut log = String::new();
    let mut largest_step = 0f32;
    let mut last = None;
    let mut changes = 0;
    let mut running_since = Some(Instant::now());
    let start = Instant::now();
    let mut block = 0;
    while block < blocks {
        let due = start + Duration::from_secs_f64(block as f64 * block_time);
        match due.checked_duration_since(Instant::now()) {
            Some(wait) => std::thread::sleep(wait),
            None => audio_thread_late += 1,
        }
        let input = (0..args.block).map(|i| audio[(block * args.block + i) % audio.len()]);
        let (mut left, mut right): (Vec<f32>, Vec<f32>) = input.map(|[l, r]| (l, r)).unzip();
        if (blocks - block) * args.block <= kept {
            given.extend_from_slice(&left);
        }
        if (blocks - block) * args.block <= kept + args.rate as usize / 2 {
            (0..STEMS.len()).for_each(|stem| remover.set_amount(stem, 0.0));
        }
        let before = Instant::now();
        processor.process(&mut [&mut left, &mut right]);
        slowest = slowest.max(before.elapsed());
        for &sample in &left {
            largest_step = largest_step.max((sample - last.unwrap_or(sample)).abs());
            last = Some(sample);
        }
        if (blocks - block) * args.block <= kept {
            heard.extend_from_slice(&left);
        }

        for event in events.try_iter() {
            match event {
                Event::Pass(time) => {
                    times.add(time);
                    all.push(time);
                    let end = start.elapsed().as_secs_f64();
                    log += &format!("{end:.3} {:.4}\n", time.as_secs_f64());
                }
                Event::Failed(error) => return Err(error),
                Event::Calibrated { hop_s } => {
                    let elapsed = start.elapsed().as_secs_f64();
                    println!("{elapsed:.1} s: calibrated, shortest hop {hop_s:.3} s");
                    calibrating = false;
                    settings.hop_s = hop_s;
                    remover.set_settings(settings)?;
                }
                Event::Running(timing) => {
                    running_since = Some(Instant::now());
                    println!(
                        "{:.1} s: running, hop {:.3} s, delay {} frames",
                        start.elapsed().as_secs_f64(),
                        timing.hop_s(),
                        timing.delay()
                    );
                }
                event => println!("{:.1} s: {event:?}", start.elapsed().as_secs_f64()),
            }
        }
        let elapsed = block as f64 * block_time;
        if let Some(every) = args.change_every
            && running_since.is_some_and(|since| since.elapsed().as_secs_f64() >= every)
        {
            changes += 1;
            running_since = None;
            settings = changed(settings, changes);
            println!(
                "{elapsed:.1} s: {settings:?}, late so far {}",
                remover.late_hops()
            );
            remover.set_settings(settings)?;
        }
        if block % ((600.0 / block_time) as usize) == 0 && block > 0 {
            println!(
                "{:.0} min: {} passes, late {}",
                elapsed / 60.0,
                all.len(),
                remover.late_hops()
            );
        }
        block += 1;
        if calibrating {
            blocks = blocks.max(block + after_calibration);
        }
    }

    if let Some(path) = &args.times {
        std::fs::write(path, log)?;
    }
    print_slowest(settling.iter().chain(&all));
    if all.is_empty() {
        return Err(Error::Engine("no pass was done in this time".into()));
    }
    all.sort();
    let ms = |time: Duration| time.as_secs_f64() * 1e3;
    let at = |share: f64| ms(all[((all.len() - 1) as f64 * share) as usize]);
    println!(
        "{:.0} s, {} passes: median {:.0} ms, p99 {:.0} ms, slowest {:.0} ms; shortest hop from \
         the latest {} passes {:.3} s",
        blocks as f64 * block_time,
        all.len(),
        at(0.5),
        at(0.99),
        at(1.0),
        times.len(),
        times.shortest_hop_s()
    );
    println!(
        "late hops {}, least slack {:.0} ms, measured delay {} frames, reported {}; slowest \
         process() {:.0} us, clock behind {audio_thread_late} times",
        remover.late_hops(),
        remover.take_least_slack().unwrap_or(0) as f64 / f64::from(args.rate) * 1e3,
        measure_delay(&given, &heard).map_or("not found".into(), |delay| delay.to_string()),
        processor.delay(),
        slowest.as_secs_f64() * 1e6,
    );
    if changes > 0 {
        let steps = audio.windows(2).map(|pair| (pair[1][0] - pair[0][0]).abs());
        println!(
            "largest step between samples {largest_step:.3}, in the source {:.3}",
            steps.fold(0.0, f32::max)
        );
    }
    remover.stop();
    Ok(())
}

/// The driver may compile kernels again while they run, which slows some passes
/// down once after a start (D140).
fn print_slowest<'a>(passes: impl Iterator<Item = &'a Duration>) {
    let mut first: Vec<_> = passes.take(100).enumerate().collect();
    let count = first.len();
    first.sort_by_key(|(_, time)| std::cmp::Reverse(*time));
    let slowest = first.iter().take(10);
    let slowest =
        slowest.map(|(i, time)| format!("{} ({:.0} ms)", i + 1, time.as_secs_f64() * 1e3));
    let slowest = slowest.collect::<Vec<_>>().join(", ");
    println!("slowest of the first {count} passes since the start: {slowest}");
}

fn changed(settings: Settings, count: u32) -> Settings {
    let fresh = Settings::new(settings.engine, settings.model);
    match count % 7 {
        1 => Settings {
            hop_s: fresh.hop_s * 1.6,
            ..settings
        },
        2 => Settings {
            lookahead_s: 0.25,
            ..settings
        },
        3 => Settings {
            crossfade_s: 0.0,
            ..settings
        },
        4 => Settings {
            window: WINDOWS[1],
            ..settings
        },
        5 => Settings {
            shifts: 2,
            hop_s: fresh.hop_s * 2.0,
            ..settings
        },
        6 => Settings {
            engine: match settings.engine {
                oxitone_stems::EngineKind::Cuda => oxitone_stems::EngineKind::Vulkan,
                _ => oxitone_stems::EngineKind::Cuda,
            },
            hop_s: 1.0,
            ..settings
        },
        _ => fresh,
    }
}

/// The shift at which the output is the input.
fn measure_delay(input: &[f32], output: &[f32]) -> Option<usize> {
    let compared = output.len() / 8;
    let output = &output[output.len() - compared..];
    let longest = input.len() - compared;
    (0..=longest).find(|delay| {
        let input = &input[longest - delay..];
        output.iter().any(|sample| *sample != 0.0) && output == &input[..compared]
    })
}

fn read_wav(path: &PathBuf) -> Result<Vec<[f32; 2]>> {
    let bytes = std::fs::read(path)?;
    let error = || Error::Engine(format!("{}: not a 16-bit stereo WAV", path.display()));
    let field = |at: usize| bytes.get(at..at + 4).ok_or_else(error);
    let mut at = 12;
    let mut stereo16 = false;
    loop {
        let size = u32::from_le_bytes(field(at + 4)?.try_into().map_err(|_| error())?) as usize;
        match field(at)? {
            b"fmt " => stereo16 = field(at + 8)?[2] == 2 && field(at + 20)?[2] == 16,
            b"data" if stereo16 => {
                let end = (at + 8 + size).min(bytes.len());
                let frames = bytes[at + 8..end].as_chunks::<4>().0.iter();
                let sample = |a, b| f32::from(i16::from_le_bytes([a, b])) / 32768.0;
                return Ok(frames
                    .map(|&[a, b, c, d]| [sample(a, b), sample(c, d)])
                    .collect());
            }
            b"data" => return Err(error()),
            _ => {}
        }
        at += 8 + size.next_multiple_of(2);
    }
}
