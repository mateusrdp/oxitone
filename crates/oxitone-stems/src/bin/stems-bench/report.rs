//! What a contributor with an untested card sends (D144, `docs/gpu-support.md`).
//!
//! Every part is a process of its own. That makes each start a real one, and
//! the report goes on if a driver takes a part down with it.

use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use clap::Args as ClapArgs;
use oxitone_stems::{EngineKind, Error, Model, PASS_SHARE, Result, Settings, WINDOWS};

use crate::{Args, seconds};

/// Longest hop that the settings allow.
const LONGEST_HOP_S: f64 = 3.0;

#[derive(ClapArgs)]
pub struct Report {
    #[arg(long, default_value = "stems-report.txt")]
    out: PathBuf,
}

struct Writer {
    file: File,
    private: Private,
}

pub fn report(task: &Report, args: &Args) -> Result<()> {
    let kind = args.engine.shipped()?;
    let model = Model::from(args.model);
    if !args.weights.is_file() {
        return Err(Error::NoModel);
    }
    // Empty caches make the first start a real one. The folder is the report's own.
    let cache = std::path::absolute(&args.cache)?.join("report");
    if cache.exists() {
        std::fs::remove_dir_all(&cache)?;
    }
    // Nvidia's driver keeps nothing if the folder is missing.
    let driver = cache.join("driver");
    std::fs::create_dir_all(&driver)?;
    let mut writer = Writer {
        file: File::create(&task.out)?,
        private: Private::new([&args.weights, &args.cache, &task.out]),
    };
    let part = |arguments: &[&str]| {
        let mut command = Command::new(std::env::current_exe()?);
        command
            .args(["--engine", args.engine.name(), "--model", model.name()])
            .arg("--weights")
            .arg(&args.weights)
            .arg("--cache")
            .arg(&cache)
            .args(args.software.then_some("--software"))
            .args(arguments)
            // The drivers' own caches would hide what a first start takes.
            .env("MESA_SHADER_CACHE_DIR", &driver)
            .env("__GL_SHADER_DISK_CACHE_PATH", &driver);
        Ok::<_, Error>(command)
    };

    println!(
        "This takes 5 to 15 minutes, or longer on a slow card. The card should do nothing else."
    );
    writer.line("OxiTone stem removal report, format 1")?;
    for line in system() {
        writer.line(&line)?;
    }
    writer.line(&format!("engine {kind:?}, model {}", model.name()))?;

    writer.title("Cards")?;
    writer.run(part(&["cards"])?)?;

    let default = Settings::new(kind, model);
    let mut pass_s = None;
    // The default window first, as in the app. Later ones reuse its kernels.
    let others = WINDOWS
        .into_iter()
        .filter(|window| *window != default.window);
    for window in [default.window].into_iter().chain(others) {
        for start in ["first start", "later start"] {
            writer.title(&format!(
                "Self-test, {:.1} s window, {start}",
                seconds(window)
            ))?;
            let frames = window.to_string();
            let lines = writer.run(part(&["self-test", "--window", &frames])?)?;
            if window == default.window {
                pass_s = lines.iter().find_map(|line| pass_time(line));
            }
        }
    }

    let streams = [
        ("Stream, 60 s", &["--seconds", "60"][..]),
        (
            "Stream with calibration",
            &["--seconds", "30", "--calibrate"],
        ),
    ];
    for (title, options) in streams {
        writer.title(title)?;
        let hop_s = match pass_s {
            None => Err("not run: the engine did not start at the default window".to_owned()),
            Some(pass_s) => hop(&default, pass_s),
        };
        match hop_s {
            Err(reason) => writer.line(&reason)?,
            Ok(hop_s) => {
                if hop_s > default.hop_s {
                    writer.line(&format!("longer hop than the default {} s", default.hop_s))?;
                }
                let hop = format!("{hop_s:.3}");
                let mut arguments = vec!["play", "--hop", &hop];
                arguments.extend(options);
                writer.run(part(&arguments)?)?;
            }
        }
    }
    writer.title("End")?;
    writer.line("complete")?;
    println!(
        "\nWritten to {}. Read it before you send it.",
        task.out.display()
    );
    if kind == EngineKind::Vulkan && args.software {
        println!("It is about Mesa's software driver, not about a card.");
    }
    Ok(())
}

/// The default, or one that leaves room for passes this long.
fn hop(default: &Settings, pass_s: f64) -> std::result::Result<f64, String> {
    if pass_s <= PASS_SHARE * default.hop_s {
        return Ok(default.hop_s);
    }
    // The first passes are not the slowest.
    let hop_s = 1.3 * pass_s / PASS_SHARE;
    if hop_s > LONGEST_HOP_S {
        return Err(format!(
            "not run: a pass takes {pass_s:.1} s, too long for the longest hop, {LONGEST_HOP_S} s"
        ));
    }
    Ok(hop_s)
}

/// From the line that `self-test` ends with.
fn pass_time(line: &str) -> Option<f64> {
    let (_, time) = line.split_once("next pass ")?;
    time.split(' ').next()?.parse().ok()
}

impl Writer {
    fn title(&mut self, title: &str) -> Result<()> {
        self.line("")?;
        self.line(&format!("== {title}"))
    }

    /// Written at once, so that a report that hangs still tells how far it got.
    fn line(&mut self, line: &str) -> Result<()> {
        let line = self.private.remove(line);
        println!("{line}");
        Ok(writeln!(self.file, "{line}")?)
    }

    /// Adds what the command prints, and returns it.
    fn run(&mut self, mut command: Command) -> Result<Vec<String>> {
        let start = Instant::now();
        let (reader, writer) = std::io::pipe()?;
        command.stdout(writer.try_clone()?).stderr(writer);
        let mut child = command.spawn()?;
        // It holds the pipe open.
        drop(command);
        let mut lines = Vec::new();
        for line in BufReader::new(reader).split(b'\n') {
            let line = String::from_utf8_lossy(&line?).trim_end().to_owned();
            if !line.is_empty() {
                self.line(&line)?;
                lines.push(line);
            }
        }
        let status = child.wait()?;
        let seconds = start.elapsed().as_secs_f64();
        let result = if status.success() { "done" } else { "FAILED" };
        self.line(&format!("{result} after {seconds:.1} s ({status})"))?;
        Ok(lines)
    }
}

/// What the numbers depend on besides the card.
fn system() -> Vec<String> {
    let read = |path: &str| std::fs::read_to_string(path).unwrap_or_default();
    let field = |text: &str, name: &str, separator: char| {
        let mut lines = text.lines().filter_map(|line| line.split_once(separator));
        let value = lines.find(|(key, _)| key.trim() == name);
        value.map_or("?".into(), |(_, value)| {
            value.trim().trim_matches('"').to_owned()
        })
    };
    let commit = Command::new("git")
        .args([
            "-C",
            env!("CARGO_MANIFEST_DIR"),
            "describe",
            "--always",
            "--dirty",
        ])
        .output();
    let commit = commit.ok().filter(|output| output.status.success());
    let commit = commit.map_or("?".into(), |output| {
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    });
    let memory = field(&read("/proc/meminfo"), "MemTotal", ':');
    let kilobytes: Option<f64> = memory.split(' ').next().and_then(|kb| kb.parse().ok());
    let memory = kilobytes.unwrap_or(0.0) / 1e6;
    vec![
        format!("OxiTone {}, commit {commit}", env!("CARGO_PKG_VERSION")),
        format!(
            "{}, Linux {}",
            field(&read("/etc/os-release"), "PRETTY_NAME", '='),
            read("/proc/sys/kernel/osrelease").trim()
        ),
        format!(
            "{}, {memory:.0} GB of memory",
            field(&read("/proc/cpuinfo"), "model name", ':'),
        ),
    ]
}

/// What must not be in a report that people post in public.
struct Private {
    folders: Vec<String>,
    names: Vec<String>,
}

impl Private {
    fn new<const N: usize>(files: [&PathBuf; N]) -> Self {
        let variable = |name: &str| std::env::var(name).ok();
        let host = std::fs::read_to_string("/proc/sys/kernel/hostname").ok();
        let names = [variable("USER"), variable("LOGNAME"), host];
        let mut folders: Vec<PathBuf> = files
            .iter()
            .filter_map(|file| std::path::absolute(file).ok())
            .collect();
        folders.extend(variable("HOME").map(PathBuf::from));
        folders.extend(std::env::current_dir());
        folders.push(env!("CARGO_MANIFEST_DIR").into());
        Self::of(folders, names.into_iter().flatten().collect())
    }

    fn of(folders: Vec<PathBuf>, names: Vec<String>) -> Self {
        let text = |folder: &PathBuf| folder.to_string_lossy().trim_end_matches('/').to_owned();
        let mut folders: Vec<_> = folders.iter().map(text).collect();
        folders.retain(|folder| !folder.is_empty());
        // A folder inside another goes first, or part of its name would stay.
        folders.sort_by_key(|folder| std::cmp::Reverse(folder.len()));
        let names = names.iter().map(|name| name.trim().to_owned());
        Self {
            folders,
            names: names.filter(|name| !name.is_empty()).collect(),
        }
    }

    fn remove(&self, line: &str) -> String {
        let mut line = line.to_owned();
        for folder in &self.folders {
            line = line.replace(folder.as_str(), "/…");
        }
        line = shorten_paths(&line);
        for name in &self.names {
            line = replace_word(&line, name, "…");
        }
        line
    }
}

/// Leaves only the last part of every absolute path.
fn shorten_paths(line: &str) -> String {
    let mut short = String::new();
    let mut rest = line;
    while let Some(at) = rest.find('/') {
        let (before, path) = rest.split_at(at);
        short += before;
        let ends = |c: char| c.is_whitespace() || "\"'`():,;<>[]".contains(c);
        let (path, after) = path.split_at(path.find(ends).unwrap_or(path.len()));
        let inside_word = short.ends_with(|c: char| c.is_alphanumeric());
        match Path::new(path).file_name() {
            Some(name) if !inside_word => {
                short += "/…/";
                short += name.to_string_lossy().trim_start_matches('…');
            }
            _ => short += path,
        }
        rest = after;
    }
    short + rest
}

/// Only whole words: a user called `mat` must not cost every `matmul`.
fn replace_word(line: &str, word: &str, with: &str) -> String {
    let part = |c: char| c.is_alphanumeric() || c == '_';
    let mut replaced = String::new();
    let mut rest = line;
    while let Some(at) = rest.find(word) {
        let (before, after) = (&rest[..at], &rest[at + word.len()..]);
        let start = before.chars().next_back().or(replaced.chars().next_back());
        let whole = !start.is_some_and(part) && !after.starts_with(part);
        replaced += before;
        replaced += if whole { with } else { word };
        rest = after;
    }
    replaced + rest
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_report_names_no_user_folder_or_computer() {
        let private = Private::of(
            vec!["/home/mat".into(), "/data/My Music/weights".into()],
            vec!["mat".into(), "tower\n".into()],
        );
        let remove = |line| private.remove(line);
        assert_eq!(remove("in /home/mat/.cache/a.json: x"), "in /…/a.json: x");
        assert_eq!(remove("open /data/My Music/weights/w.st"), "open /…/w.st");
        assert_eq!(remove("mat@tower: matmul of mat"), "…@…: matmul of …");
        assert_eq!(
            remove("driver at \"/usr/lib/libvulkan.so\""),
            "driver at \"/…/libvulkan.so\""
        );
        for kept in ["12 passes/s", "a / b", "matmul_simple", "1024x64"] {
            assert_eq!(remove(kept), kept);
        }
    }

    #[test]
    fn a_slow_card_gets_a_longer_hop_or_no_stream() {
        let default = Settings::new(EngineKind::Vulkan, Model::SixStems);
        assert_eq!(hop(&default, 0.24), Ok(0.5));
        let longer = hop(&default, 0.7).unwrap();
        assert!((longer - 1.3).abs() < 1e-9);
        assert!(hop(&default, 2.0).unwrap_err().contains("2.0 s"));
        let line = "5.0 s window: error 4.5e-8, start 0.42 s, next pass 0.241 s";
        assert_eq!(pass_time(line), Some(0.241));
        assert_eq!(pass_time("Error: the model is missing"), None);
    }
}
