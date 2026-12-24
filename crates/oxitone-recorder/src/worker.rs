//! The thread that writes one take to its file. It sleeps until the audio
//! thread or the control side wakes it, and ends with the file.
//!
//! UNTESTED: a disk that is full or stalls.
//! - Done: a failed write ends the recording with its reason; what was
//!   overwritten in the ring becomes silence and is counted.
//! - Known: both work with an unusable folder, and with audio that comes faster
//!   than it can be encoded.
//! - Unknown: what a full disk leaves at the end of each format.
//! - Left: record to a small file system until it is full.

use std::fs::{self, File};
use std::io::{self, BufWriter};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread::JoinHandle;

use oxitone_core::ChannelLayout;

use crate::encoder::{self, Encoder, Error};
use crate::limit::MixLimiter;
use crate::settings::{Format, RecorderSettings};
use crate::take::Take;

/// Frames that are encoded at once.
const CHUNK: usize = 4096;

/// How far a recording has come.
#[derive(Debug, Clone, PartialEq)]
pub struct Progress {
    pub file: PathBuf,
    pub seconds: f64,
    /// Seconds within it that are silent because the disk was too slow.
    pub lost_seconds: f64,
}

pub(crate) enum Event {
    /// Once a second.
    Progress(Progress),
    /// The file is complete.
    Saved(Progress),
    /// Nothing was played, so there is no file.
    Empty,
    Failed(Error),
}

pub(crate) fn spawn(
    take: Arc<Take>,
    layout: ChannelLayout,
    settings: RecorderSettings,
    folder: PathBuf,
    report: impl Fn(Event) + Send + 'static,
) -> io::Result<JoinHandle<()>> {
    let thread = std::thread::Builder::new().name("oxitone-recorder".into());
    thread.spawn(move || {
        let end = record(&take, &layout, &settings, &folder, &report);
        report(end.unwrap_or_else(Event::Failed));
    })
}

fn record(
    take: &Take,
    layout: &ChannelLayout,
    settings: &RecorderSettings,
    folder: &Path,
    report: &impl Fn(Event),
) -> Result<Event, Error> {
    let format = settings.format;
    encoder::check(format, layout)?;
    fs::create_dir_all(folder)?;
    let (path, file) = create_file(folder, format)?;
    let encoder = encoder::open(BufWriter::new(file), settings, take.rate, layout)?;
    let channels = encoder.mapping().channels();
    let mut writer = Writer {
        take,
        limiter: (take.includes_input()).then(|| MixLimiter::new(take.rate, channels)),
        encoder,
        position: 0,
        lost: 0,
        samples: Vec::with_capacity(CHUNK * layout.channels()),
    };
    let progress = |writer: &Writer| {
        let seconds = |frames: u64| frames as f64 / f64::from(take.rate);
        Progress {
            file: path.clone(),
            seconds: seconds(writer.position),
            lost_seconds: seconds(writer.lost),
        }
    };
    report(Event::Progress(progress(&writer)));
    let mut reported_second = 0;
    loop {
        let (end, is_last) = take.wait();
        writer.write_until(end)?;
        if is_last {
            break;
        }
        let second = writer.position / u64::from(take.rate);
        if second != reported_second {
            reported_second = second;
            report(Event::Progress(progress(&writer)));
        }
    }
    if writer.position == 0 {
        fs::remove_file(&path)?;
        return Ok(Event::Empty);
    }
    let progress = progress(&writer);
    writer.finish()?;
    Ok(Event::Saved(progress))
}

struct Writer<'a> {
    take: &'a Take,
    encoder: Box<dyn Encoder>,
    /// For a mix. The output alone is written as it is.
    limiter: Option<MixLimiter>,
    position: u64,
    lost: u64,
    samples: Vec<f32>,
}

impl Writer<'_> {
    fn write_until(&mut self, end: u64) -> Result<(), Error> {
        while self.position < end {
            let frames = (end - self.position).min(CHUNK as u64);
            let mapping = self.encoder.mapping();
            let is_intact =
                self.take
                    .read(self.position, frames as usize, mapping, &mut self.samples);
            // Lost audio becomes silence, so that what follows keeps its time.
            if !is_intact {
                self.lost += frames;
            }
            if let Some(limiter) = &mut self.limiter {
                limiter.process(&mut self.samples);
            }
            self.encoder.write(&self.samples)?;
            self.position += frames;
        }
        Ok(())
    }

    fn finish(mut self) -> Result<(), Error> {
        if let Some(limiter) = &mut self.limiter {
            limiter.finish(&mut self.samples);
            self.encoder.write(&self.samples)?;
        }
        self.encoder.finish()
    }
}

/// A new file named after the local time. An existing one is never replaced.
fn create_file(folder: &Path, format: Format) -> io::Result<(PathBuf, File)> {
    let stem = format!("OxiTone {}", local_time());
    let extension = format.extension();
    let mut number = 1;
    loop {
        let name = match number {
            1 => format!("{stem}.{extension}"),
            _ => format!("{stem} ({number}).{extension}"),
        };
        let path = folder.join(name);
        match File::create_new(&path) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => number += 1,
            result => return result.map(|file| (path, file)),
        }
    }
}

/// Without colons, which some file systems refuse.
fn local_time() -> String {
    // SAFETY: both functions only fill the structures they are given, for which
    // zeros are valid.
    let time = unsafe {
        let now = libc::time(std::ptr::null_mut());
        let mut time: libc::tm = std::mem::zeroed();
        libc::localtime_r(&now, &mut time);
        time
    };
    format!(
        "{:04}-{:02}-{:02} {:02}-{:02}-{:02}",
        time.tm_year + 1900,
        time.tm_mon + 1,
        time.tm_mday,
        time.tm_hour,
        time.tm_min,
        time.tm_sec
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_files_of_one_second_get_different_names() {
        let folder = tempfile::tempdir().unwrap();
        let names: Vec<_> = (0..3)
            .map(|_| create_file(folder.path(), Format::Ogg).unwrap().0)
            .collect();
        assert_ne!(names[0], names[1]);
        assert_ne!(names[1], names[2]);
        assert!(names.iter().all(|name| name.extension().unwrap() == "ogg"));
    }
}
