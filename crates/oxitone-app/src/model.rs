//! The separation models: where they are kept, and their downloads. They are
//! never shipped, because their licence is unclear.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use oxitone_stems::Model;
use sha2::{Digest, Sha256};

/// The author's file at a fixed revision.
pub struct Source {
    url: &'static str,
    hash: &'static str,
    pub size: u64,
}

pub fn source(model: Model) -> Source {
    match model {
        Model::SixStems => Source {
            url: "https://huggingface.co/adefossez/HTDemucs-6s/resolve/\
                  3c5ee475be622df764938de97e4281a7b07ffa58/5c90dfd2.safetensors",
            hash: "d2a1745f0744721f6b8ca5bf469b67c651ea5ed1b52998cab033b2158609d411",
            size: 54_885_744,
        },
        Model::FourStems => Source {
            url: "https://huggingface.co/adefossez/HTDemucs/resolve/\
                  cbc8a9b1a87023b7fd74e7b3412e6321c0eab003/955717e8.safetensors",
            hash: "d9fa14133cfcc034a6758923bb3a8ca9f8dfd0b582134643bbf83f72c17576dd",
            size: 84_025_440,
        },
    }
}

/// Where each model is or will be.
pub fn paths(data: &Path) -> HashMap<Model, PathBuf> {
    let path = |model: Model| data.join(format!("oxitone/models/{}.safetensors", model.name()));
    Model::ALL.map(|model| (model, path(model))).into()
}

/// Longest time for a whole file. A line that takes longer is slower than
/// 25 kB/s, or has stalled.
const LONGEST: Duration = Duration::from_secs(3600);

/// What happened to one download.
#[derive(Debug, Clone, PartialEq)]
pub struct Progress {
    /// The number of the [`Download`], because one that was cancelled can still
    /// report when the next one runs.
    pub download: u64,
    pub state: State,
}

#[derive(Debug, Clone, PartialEq)]
pub enum State {
    Percent(u8),
    Done,
    Cancelled,
    Failed(String),
}

/// Runs on a thread of its own until it ends or is dropped.
pub struct Download {
    number: u64,
    cancel: Arc<AtomicBool>,
}

impl Drop for Download {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl Download {
    pub fn start(
        source: Source,
        target: PathBuf,
        report: impl Fn(Progress) + Send + 'static,
    ) -> Self {
        static NUMBER: AtomicU64 = AtomicU64::new(0);
        let number = NUMBER.fetch_add(1, Ordering::Relaxed);
        let report = move |state| {
            report(Progress {
                download: number,
                state,
            });
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let cancelled = cancel.clone();
        let run = move || {
            let end = match fetch(&source, &target, number, &cancelled, &report) {
                Ok(true) => State::Done,
                Ok(false) => State::Cancelled,
                Err(error) => State::Failed(error),
            };
            log::info!("download of {}: {end:?}", target.display());
            report(end);
        };
        std::thread::Builder::new()
            .name("oxitone-model".into())
            .spawn(run)
            .expect("spawning the download thread");
        Download { number, cancel }
    }

    pub fn number(&self) -> u64 {
        self.number
    }
}

/// Whether it was completed, not cancelled.
fn fetch(
    source: &Source,
    target: &Path,
    number: u64,
    cancelled: &AtomicBool,
    report: &dyn Fn(State),
) -> Result<bool, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(30)))
        .timeout_recv_response(Some(Duration::from_secs(30)))
        .timeout_recv_body(Some(LONGEST))
        .build()
        .into();
    let response = agent.get(source.url).call().map_err(|e| e.to_string())?;
    let body = response.into_body().into_reader();
    save(
        body,
        target,
        number,
        (source.size, source.hash),
        cancelled,
        report,
    )
}

/// Writes `body` next to `target`, and gives it that name only once its size
/// and hash are right. The `number` keeps two downloads out of one file.
fn save(
    mut body: impl Read,
    target: &Path,
    number: u64,
    (size, hash): (u64, &str),
    cancelled: &AtomicBool,
    report: &dyn Fn(State),
) -> Result<bool, String> {
    let folder = target.parent().ok_or("no folder for the model")?;
    let part = target.with_extension(format!("part{number}"));
    let result = (|| -> std::io::Result<Option<bool>> {
        fs::create_dir_all(folder)?;
        let mut file = File::create(&part)?;
        let (mut hasher, mut buffer) = (Sha256::new(), vec![0; 1 << 16]);
        let (mut done, mut told) = (0, None);
        loop {
            if cancelled.load(Ordering::Relaxed) {
                return Ok(None);
            }
            let read = body.read(&mut buffer)?;
            done += read as u64;
            if read == 0 || done > size {
                break;
            }
            file.write_all(&buffer[..read])?;
            hasher.update(&buffer[..read]);
            let percent = (done * 100 / size) as u8;
            if told != Some(percent) {
                told = Some(percent);
                report(State::Percent(percent));
            }
        }
        let found: String = hasher
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        if done != size || found != hash {
            return Ok(Some(false));
        }
        file.sync_all()?;
        fs::rename(&part, target)?;
        Ok(Some(true))
    })();
    if !matches!(result, Ok(Some(true))) {
        let _ = fs::remove_file(&part);
    }
    match result {
        Ok(Some(true)) => Ok(true),
        Ok(Some(false)) => Err("the file is not the expected one".into()),
        Ok(None) => Ok(false),
        Err(error) => Err(error.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    #[test]
    fn only_the_right_file_gets_the_name() {
        let folder = std::env::temp_dir().join(format!("oxitone-model-{}", std::process::id()));
        let target = &paths(&folder)[&Model::FourStems];
        let (go, stop) = (AtomicBool::new(false), AtomicBool::new(true));
        let run = |body: &[u8], cancelled: &AtomicBool| {
            save(body, target, 0, (3, ABC), cancelled, &|_| {})
        };
        assert!(run(b"abd", &go).is_err());
        assert!(run(b"ab", &go).is_err());
        assert!(run(b"abcd", &go).is_err());
        assert_eq!(run(b"abc", &stop), Ok(false));
        assert!(
            fs::read_dir(target.parent().unwrap())
                .unwrap()
                .next()
                .is_none()
        );
        assert_eq!(run(b"abc", &go), Ok(true));
        assert_eq!(fs::read(target).unwrap(), b"abc");
        fs::remove_dir_all(folder).unwrap();
    }

    /// A body that starts another download of the same model while it is read,
    /// and is cancelled then.
    struct Slow<'a>(&'a Path, &'a AtomicBool);

    impl Read for Slow<'_> {
        fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
            let go = AtomicBool::new(false);
            let second = save(&b"abc"[..], self.0, 1, (3, ABC), &go, &|_| {});
            assert_eq!(second, Ok(true));
            self.1.store(true, Ordering::Relaxed);
            buffer[0] = b'x';
            Ok(1)
        }
    }

    #[test]
    fn a_cancelled_download_leaves_the_next_one_alone() {
        let folder = std::env::temp_dir().join(format!("oxitone-two-{}", std::process::id()));
        let target = &folder.join("model.safetensors");
        let cancel = AtomicBool::new(false);
        let first = save(Slow(target, &cancel), target, 0, (3, ABC), &cancel, &|_| {});
        assert_eq!(first, Ok(false));
        assert_eq!(fs::read(target).unwrap(), b"abc");
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 1);
        fs::remove_dir_all(folder).unwrap();
    }
}
